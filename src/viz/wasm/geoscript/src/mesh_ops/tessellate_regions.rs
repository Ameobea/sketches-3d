//! Two-cap solid over a domain partitioned along feature curves
//! (docs/field-region-split-design.md): every boundary edge is densified once against all regions
//! sharing it, each region is refined by the unchanged per-cap machinery, shared rails are
//! conformed slot-for-slot, and the solid is assembled by slot identity — one top rim everywhere (φ
//! is shared), one offset rim where the regions' offset caps meet (kink) or two rims joined by a
//! wall strip (jump).  Creases inside a region get the unsplit path's rung-1 treatment.

use std::{cell::RefCell, rc::Rc};

use fxhash::{FxHashMap, FxHashSet};
use mesh::{
  linked_mesh::{DisplacementNormalMethod, EdgeSplitPos, FaceKey, Vec3, Vertex, VertexKey},
  LinkedMesh,
};

use super::displace;
use super::tessellate_polygon::{
  cap_border, conform_ring_pair, densify_segment_under_embed, domain_scales, flatten_paths,
  flattening_probes, guard_scan_points, prime, refine_cap, segment_guard_roots, uv_bits,
  walk_boundary_ring, CreaseUvs, EmbedFrame, GuardEval, Prime, RefineEnv, RefineStats, SurfPt,
  SurfSel, RING_SNAP_T,
};
use crate::{ErrorStack, Vec2};

pub type Surf<'a> = &'a dyn Fn(Vec2) -> Result<Vec3, ErrorStack>;

/// `embed_path`'s crease machinery (design §12), run inside every region.
pub struct Creases<'a> {
  /// Embed guards first (`n_embed` of them), then thickness guards.
  pub guards: GuardEval<'a>,
  pub n_embed: usize,
  /// The guards among `common` whose zero set runs along the domain edge `a→b`.
  pub edge_bits: &'a dyn Fn(Vec2, Vec2, u16) -> u16,
  /// A surface's two-sided mean across the creases `bits` at `uv`.
  pub mean: &'a dyn Fn(Surf, Vec2, u16) -> Option<Vec3>,
}

/// How the offset side closes over the gap an embed kink opens on its convex side.
#[derive(Clone, Copy, PartialEq)]
pub enum Join {
  Bevel,
  Miter,
  Round,
}

pub struct CapVert {
  pub uv: Vec2,
  /// The region whose offset cap it belongs to; `None` on the top cap.
  pub region: Option<usize>,
  /// A region whose cap holds it.
  pub owner: usize,
  pub crease: u16,
}

/// A path loop or feature curve, as the top-surface vertex at each of its boundary slots.  Walls
/// hang off rails: their UVs run along one.
pub struct Rail {
  pub closed: bool,
  pub top: Vec<VertexKey>,
}

/// The assembled solid with what attribute authoring needs to know about it.
pub struct RegionSolid {
  pub mesh: LinkedMesh<()>,
  pub stats: RefineStats,
  pub top_faces: FxHashSet<FaceKey>,
  pub off_faces: FxHashSet<FaceKey>,
  pub wall_rail: FxHashMap<FaceKey, usize>,
  /// Every cap vertex, and the wall-only vertices of junction columns (as offset vertices).
  pub caps: FxHashMap<VertexKey, CapVert>,
  pub rails: Vec<Rail>,
  /// (rail, vertex of one of its walls) → slot along the rail.
  pub rail_slot: FxHashMap<(usize, VertexKey), usize>,
  /// Offset-cap vertex → frame of its region's offset surface; filled by the caller.
  pub psi: FxHashMap<VertexKey, EmbedFrame>,
  /// Top-cap vertex → frame of its region's own top sheet, where that isn't the embed's; filled
  /// by the caller.
  pub phi: FxHashMap<VertexKey, EmbedFrame>,
}

struct RegionProbe<'a> {
  embed: Surf<'a>,
  off: Surf<'a>,
  cache: RefCell<FxHashMap<[u32; 2], SurfPt>>,
}

impl RegionProbe<'_> {
  fn get(&self, uv: Vec2) -> Result<SurfPt, ErrorStack> {
    if let Some(&hit) = self.cache.borrow().get(&uv_bits(uv)) {
      return Ok(hit);
    }
    let pt = SurfPt {
      top: (self.embed)(uv)?,
      off: (self.off)(uv)?,
    };
    self.cache.borrow_mut().insert(uv_bits(uv), pt);
    Ok(pt)
  }
}

/// Identity of a boundary point shared across regions: an input point, a densified point of an
/// edge (canonical index), or a mesher-inserted point `(edge, sub-segment, canonical rank)`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
  Pt(usize),
  Dense(usize, usize),
  Extra(usize, usize, usize),
}

struct Edge {
  a: usize,
  b: usize,
  regions: Vec<usize>,
  chain: Vec<Vec2>,
}

/// Where three or more regions meet inside the domain.  Classes are the offset vertices on the
/// shared fiber.
struct Junction {
  /// Region → its column's class.
  of: FxHashMap<usize, usize>,
  /// Edge → (the region its chain starts from, the classes its wall's end runs through).
  walls: FxHashMap<usize, (usize, Vec<usize>)>,
  pos: Vec<Vec3>,
}

fn root(class: &mut [usize], mut i: usize) -> usize {
  while class[i] != i {
    class[i] = class[class[i]];
    i = class[i];
  }
  i
}

struct Region {
  top: LinkedMesh<()>,
  top_uvs: Vec<Vec2>,
  top_crease: CreaseUvs,
  off: LinkedMesh<()>,
  off_uvs: Vec<Vec2>,
  off_crease: CreaseUvs,
  rings: Vec<Ring>,
}

/// One boundary loop of a region.
struct Ring {
  /// (top ix, off ix) per boundary slot, in loop order.
  rail: Vec<(usize, usize)>,
  /// Rail index of each dense loop point.
  anchors: Vec<usize>,
  dense_slots: Vec<Slot>,
  /// Per dense segment: (edge, canonical sub-segment, traversed a→b).
  segs: Vec<(usize, usize, bool)>,
}

impl Ring {
  fn seg_end(&self, s: usize) -> usize {
    self.anchors.get(s + 1).copied().unwrap_or(self.rail.len())
  }
}

fn split_border(
  mesh: &mut LinkedMesh<()>,
  uvs: &mut Vec<Vec2>,
  a: usize,
  b: usize,
  rel: f32,
  uv: Vec2,
  pos: Vec3,
) -> Option<usize> {
  let va = VertexKey::dense(a as u32);
  let ek = mesh.get_edge_key([va, VertexKey::dense(b as u32)])?;
  let vk = mesh.split_edge(
    ek,
    EdgeSplitPos {
      pos: rel.clamp(1e-3, 1. - 1e-3),
      start_vtx_key: va,
    },
    DisplacementNormalMethod::Interpolate,
  );
  mesh.vertices[vk].position = pos;
  uvs.push(uv);
  Some(vk.ix() as usize)
}

fn has_directed(mesh: &LinkedMesh<()>, a: VertexKey, b: VertexKey) -> bool {
  mesh.get_edge_key([a, b]).is_some_and(|ek| {
    mesh.edges[ek].faces.iter().any(|&fk| {
      let vs = mesh.faces[fk].vertices;
      (0..3).any(|i| vs[i] == a && vs[(i + 1) % 3] == b)
    })
  })
}

/// Triangulates the strip between two vertex chains running side by side (each may be a single
/// vertex); the first triangle carries `l[0] → r[0]`.
fn zipper(l: &[VertexKey], r: &[VertexKey]) -> Vec<[VertexKey; 3]> {
  let (mut i, mut j) = (0, 0);
  let mut out = Vec::new();
  while i + 1 < l.len() || j + 1 < r.len() {
    let adv_l = j + 1 >= r.len()
      || (i + 1 < l.len()
        && (i + 1) as f32 / (l.len() - 1) as f32 <= (j + 1) as f32 / (r.len() - 1) as f32);
    if adv_l {
      out.push([l[i], r[j], l[i + 1]]);
      i += 1;
    } else {
      out.push([l[i], r[j], r[j + 1]]);
      j += 1;
    }
  }
  out
}

fn add_oriented(mesh: &mut LinkedMesh<()>, l: &[VertexKey], r: &[VertexKey]) -> Vec<FaceKey> {
  let flip = has_directed(mesh, l[0], r[0]);
  (zipper(l, r).into_iter())
    .map(|[a, b, c]| mesh.add_face(if flip { [c, b, a] } else { [a, b, c] }, ()))
    .collect()
}

/// `regions` are an outer loop plus hole loops each, of indices into `pts`; neighbouring regions
/// share edges (same index pairs), outer edges belong to one region.  `offsets[r]` is region `r`'s
/// offset surface, and `quiet[r]` flags the guards to ignore inside it.
/// `tops[r]` is its top surface: the regions either side of a border agree on it unless the
/// embed is torn there, and then the caller has cut the border in two (a copy of its points per
/// side).  `torn` flags the guards switching such a tear, which stay quiet on the top cap too.
/// `Ok(None)` when a topology precondition fails; the caller falls back to the unsplit path.
pub fn tessellate_regions_two_caps(
  pts: &[Vec2],
  regions: &[Vec<Vec<usize>>],
  chains: &[(Vec<usize>, bool)],
  flipped: bool,
  tol: f32,
  tops: &[Surf],
  offsets: &[Surf],
  cr: &Creases,
  quiet: &[Vec<bool>],
  torn: &[bool],
  join: Join,
) -> Result<Option<RegionSolid>, ErrorStack> {
  let top_masked = |q: Vec<bool>| {
    move |uv: Vec2| {
      let mut v = (cr.guards)(uv)?;
      v.truncate(cr.n_embed);
      for (x, _) in v.iter_mut().zip(&q).filter(|(_, &q)| q) {
        *x = 1.;
      }
      Some(v)
    }
  };
  let top_guards: Vec<_> = (quiet.iter())
    .map(|q| top_masked(q.iter().zip(torn).map(|(q, t)| *q && *t).collect()))
    .collect();
  let masked = |q: Vec<bool>| {
    move |uv: Vec2| {
      let mut v = (cr.guards)(uv)?;
      for (x, _) in v.iter_mut().zip(&q).filter(|(_, &q)| q) {
        *x = 1.;
      }
      Some(v)
    }
  };
  let region_guards: Vec<_> = quiet.iter().map(|q| masked(q.clone())).collect();
  let probes: Vec<RegionProbe> = offsets
    .iter()
    .zip(tops)
    .map(|(&off, &embed)| RegionProbe {
      embed,
      off,
      cache: RefCell::default(),
    })
    .collect();

  let mut edges: Vec<Edge> = Vec::new();
  let mut edge_ix: FxHashMap<(usize, usize), usize> = FxHashMap::default();
  for (r, l) in regions
    .iter()
    .enumerate()
    .flat_map(|(r, ls)| ls.iter().map(move |l| (r, l)))
  {
    for k in 0..l.len() {
      let (p, q) = (l[k], l[(k + 1) % l.len()]);
      let (a, b) = (p.min(q), p.max(q));
      let e = *edge_ix.entry((a, b)).or_insert_with(|| {
        edges.push(Edge {
          a,
          b,
          regions: Vec::new(),
          chain: Vec::new(),
        });
        edges.len() - 1
      });
      edges[e].regions.push(r);
    }
  }
  let mut edge_crease = CreaseUvs::default();
  prime(Prime::Guards, || {
    let scan = |e: &Edge| guard_scan_points(pts[e.a], pts[e.b]);
    edges.iter().flat_map(scan).collect()
  });
  prime(Prime::Surface, || {
    let probes = |e: &Edge| {
      flattening_probes(pts[e.a], pts[e.b])
        .into_iter()
        .chain([pts[e.b]])
    };
    edges.iter().flat_map(probes).collect()
  });
  for e in &mut edges {
    if e.regions.len() > 2 || (e.regions.len() == 2 && e.regions[0] == e.regions[1]) {
      return Ok(None);
    }
    let edge_guards = masked(
      (0..quiet[e.regions[0]].len())
        .map(|k| e.regions.iter().all(|&r| quiet[r][k]))
        .collect(),
    );
    let guards: GuardEval = &edge_guards;
    let g = |uv: Vec2| guards(uv).map(Rc::new);
    let mut chain = vec![pts[e.a]];
    if segment_guard_roots(pts[e.a], pts[e.b], guards, &mut edge_crease, &mut chain).is_none() {
      chain.truncate(1);
    }
    chain.push(pts[e.b]);
    for &r in &e.regions {
      let probe = |uv: Vec2| probes[r].get(uv);
      let mut out = vec![chain[0]];
      for w in chain.windows(2) {
        densify_segment_under_embed(
          w[0],
          w[1],
          probe(w[0])?,
          probe(w[1])?,
          g(w[0]),
          g(w[1]),
          &probe,
          Some(guards),
          tol,
          SurfSel::Both,
          0,
          &mut out,
          &mut edge_crease,
        )?;
        out.push(w[1]);
      }
      chain = out;
    }
    e.chain = chain;
  }

  let mut stats = RefineStats {
    converged: true,
    ..Default::default()
  };
  let mut regs: Vec<Region> = Vec::with_capacity(regions.len());
  for (r, ls) in regions.iter().enumerate() {
    let mut denses = Vec::with_capacity(ls.len());
    let mut rings = Vec::with_capacity(ls.len());
    for l in ls {
      let (mut dense, mut dense_slots, mut segs) = (Vec::new(), Vec::new(), Vec::new());
      for k in 0..l.len() {
        let (p, q) = (l[k], l[(k + 1) % l.len()]);
        let ei = edge_ix[&(p.min(q), p.max(q))];
        let e = &edges[ei];
        let (fwd, m) = (p == e.a, e.chain.len() - 1);
        for i in 0..m {
          let c = if fwd { i } else { m - i };
          dense.push(e.chain[c]);
          dense_slots.push(match c {
            0 => Slot::Pt(e.a),
            _ if c == m => Slot::Pt(e.b),
            _ => Slot::Dense(ei, c),
          });
          segs.push((ei, if fwd { i } else { m - 1 - i }, fwd));
        }
      }
      denses.push(dense);
      rings.push(Ring {
        rail: Vec::new(),
        anchors: Vec::new(),
        dense_slots,
        segs,
      });
    }

    let probe = |uv: Vec2| probes[r].get(uv);
    let (coords, subpath_lengths) = flatten_paths(&denses)?;
    let (min_split_edge, dedup_radius) = domain_scales(&coords);
    let env = RefineEnv {
      probe: &probe,
      coords: &coords,
      subpath_lengths: &subpath_lengths,
      flipped,
      tol,
      min_split_edge,
      dedup_radius,
    };
    let (mut top_crease, mut off_crease) = (edge_crease.clone(), edge_crease.clone());
    let (mut top, mut top_uvs, st) = refine_cap(
      &env,
      SurfSel::Top,
      (cr.n_embed > 0).then_some(&top_guards[r]),
      &mut top_crease,
    )?;
    let (mut off, mut off_uvs, so) =
      refine_cap(&env, SurfSel::Off, Some(&region_guards[r]), &mut off_crease)?;
    for s in [st, so] {
      stats.stalled += s.stalled;
      stats.budget_hit |= s.budget_hit;
      stats.converged &= s.converged;
    }
    let (bt, bo) = (cap_border(&top, &top_uvs), cap_border(&off, &off_uvs));
    let Some(walked) = denses
      .iter()
      .map(|d| Some((walk_boundary_ring(&bt, d)?, walk_boundary_ring(&bo, d)?)))
      .collect::<Option<Vec<_>>>()
    else {
      return Ok(None);
    };
    for ((dense, (rt, ro)), ring) in denses.iter().zip(walked).zip(&mut rings) {
      let Some((rt, ro)) = conform_ring_pair(
        dense,
        &rt,
        &mut top,
        &mut top_uvs,
        SurfSel::Top,
        &ro,
        &mut off,
        &mut off_uvs,
        SurfSel::Off,
        &probe,
      )?
      else {
        return Ok(None);
      };
      ring.rail = rt.into_iter().zip(ro).collect();
      for (i, &(ti, _)) in ring.rail.iter().enumerate() {
        let k = ring.anchors.len();
        if k < dense.len() && uv_bits(top_uvs[ti]) == uv_bits(dense[k]) {
          ring.anchors.push(i);
        }
      }
      if ring.anchors.len() != dense.len() {
        return Ok(None);
      }
    }
    regs.push(Region {
      top,
      top_uvs,
      top_crease,
      off,
      off_uvs,
      off_crease,
      rings,
    });
  }

  // Cross-region conform: the min-angle mesher splits shared rails independently per region, so
  // splice each side's extra points into the other until both carry the same slot sequence.
  for (ei, e) in edges.iter().enumerate() {
    let &[ra, rb] = e.regions.as_slice() else {
      continue;
    };
    for j in 0..e.chain.len() - 1 {
      let (c0, d) = (e.chain[j], e.chain[j + 1] - e.chain[j]);
      let param = |uv: Vec2| (uv - c0).dot(&d) / d.norm_squared();
      let seg_of = |reg: &Region| {
        reg
          .rings
          .iter()
          .enumerate()
          .find_map(|(g, ring)| {
            let s = ring
              .segs
              .iter()
              .position(|&(e2, j2, _)| e2 == ei && j2 == j)?;
            Some((g, s))
          })
          .unwrap()
      };
      let extras = |reg: &Region, (g, s): (usize, usize)| -> Vec<(f32, Vec2)> {
        let ring = &reg.rings[g];
        let mut v: Vec<(f32, Vec2)> = (ring.anchors[s] + 1..ring.seg_end(s))
          .map(|i| {
            let uv = reg.top_uvs[ring.rail[i].0];
            (param(uv), uv)
          })
          .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v
      };
      let (sa, sb) = (seg_of(&regs[ra]), seg_of(&regs[rb]));
      let (xa, xb) = (extras(&regs[ra], sa), extras(&regs[rb], sb));
      let (mut miss_a, mut miss_b) = (Vec::new(), Vec::new());
      let (mut i, mut k) = (0, 0);
      while i < xa.len() || k < xb.len() {
        match (xa.get(i), xb.get(k)) {
          (Some(a), Some(b)) if (a.0 - b.0).abs() < RING_SNAP_T => {
            i += 1;
            k += 1;
          }
          (Some(a), Some(b)) if a.0 < b.0 => {
            miss_b.push(*a);
            i += 1;
          }
          (Some(a), None) => {
            miss_b.push(*a);
            i += 1;
          }
          (_, Some(b)) => {
            miss_a.push(*b);
            k += 1;
          }
          (None, None) => unreachable!(),
        }
      }
      for (r, (g, s), miss) in [(ra, sa, miss_a), (rb, sb, miss_b)] {
        let probe = &probes[r];
        let Region {
          top,
          top_uvs,
          off,
          off_uvs,
          rings,
          ..
        } = &mut regs[r];
        let ring = &mut rings[g];
        let fwd = ring.segs[s].2;
        let u = |t: f32| if fwd { t } else { 1. - t };
        for (t, uv) in miss {
          let (lo, hi) = (ring.anchors[s], ring.seg_end(s));
          let n = ring.rail.len();
          let uv_at = |i: usize| top_uvs[ring.rail[i % n].0];
          let ip = (lo + 1..hi)
            .find(|&i| u(param(uv_at(i))) > u(t))
            .unwrap_or(hi);
          let (prev, next) = (ring.rail[ip - 1], ring.rail[ip % n]);
          let (u0, u1) = (u(param(uv_at(ip - 1))), u(param(uv_at(ip))));
          let rel = (u(t) - u0) / (u1 - u0);
          let sp = probe.get(uv)?;
          let (Some(nt), Some(no)) = (
            split_border(top, top_uvs, prev.0, next.0, rel, uv, sp.top),
            split_border(off, off_uvs, prev.1, next.1, rel, uv, sp.off),
          ) else {
            return Ok(None);
          };
          ring.rail.insert(ip, (nt, no));
          for a in &mut ring.anchors[s + 1..] {
            *a += 1;
          }
        }
      }
    }
  }

  // Ψ = φ + s·t·N tears across φ kinks, so a crease-pinned offset vertex moves to the two-sided
  // mean, as unsplit.
  for (reg, &off) in regs.iter_mut().zip(offsets) {
    for (i, uv) in reg.off_uvs.iter().enumerate() {
      if let Some(p) = reg
        .off_crease
        .get(&uv_bits(*uv))
        .and_then(|&bits| (cr.mean)(off, *uv, bits))
      {
        reg.off.vertices[VertexKey::dense(i as u32)].position = p;
      }
    }
  }

  // Slot identity per rail position; extras ranked in canonical order so both sides agree.
  let keys: Vec<Vec<Vec<Slot>>> = regs
    .iter()
    .map(|reg| {
      reg
        .rings
        .iter()
        .map(|ring| {
          let mut keys = Vec::with_capacity(ring.rail.len());
          for s in 0..ring.anchors.len() {
            keys.push(ring.dense_slots[s]);
            let (ei, j, fwd) = ring.segs[s];
            let n = ring.seg_end(s) - ring.anchors[s] - 1;
            keys.extend((0..n).map(|m| Slot::Extra(ei, j, if fwd { m } else { n - 1 - m })));
          }
          keys
        })
        .collect()
    })
    .collect();

  let eps = tol * 1e-2;
  let kink: Vec<bool> = edges
    .iter()
    .map(|e| -> Result<bool, ErrorStack> {
      let &[ra, rb] = e.regions.as_slice() else {
        return Ok(false);
      };
      for p in [pts[e.a], pts[e.b]] {
        if (probes[ra].get(p)?.off - probes[rb].get(p)?.off).norm() > eps {
          return Ok(false);
        }
      }
      Ok(true)
    })
    .collect::<Result<_, _>>()?;

  // Interior junctions.  Every region's column lies on one fiber, and each wall covers the span
  // between its two regions' levels, so a span can be covered by more than two walls (a
  // checkerboard corner; two curves touching).  Walls bounding the same solid sector over a span
  // share its edge, and the vertices at each level are split to match, which leaves every edge
  // with two faces: solids that meet only along the fiber come out pinched apart.
  let mut at_pt: FxHashMap<usize, Vec<(usize, Vec3, f32)>> = FxHashMap::default();
  let mut fiber: FxHashMap<usize, Vec<Vec3>> = FxHashMap::default();
  for (r, reg) in regs.iter().enumerate() {
    for (ring, keys) in reg.rings.iter().zip(&keys[r]) {
      for (&(ti, oi), &slot) in ring.rail.iter().zip(keys) {
        if let Slot::Pt(p) = slot {
          let at = |m: &LinkedMesh<()>, i: usize| m.vertices[VertexKey::dense(i as u32)].position;
          let op = at(&reg.off, oi);
          let dir = op - at(&reg.top, ti);
          at_pt.entry(p).or_default().push((r, op, dir.norm()));
          fiber.entry(p).or_default().push(dir);
        }
      }
    }
  }
  let mut incident: FxHashMap<usize, Vec<usize>> = FxHashMap::default();
  for (ei, e) in edges.iter().enumerate() {
    incident.entry(e.a).or_default().push(ei);
    incident.entry(e.b).or_default().push(ei);
  }
  // Regions around a point share an offset vertex only through borders both run along: two that
  // merely touch there (either side of a curve tangent to the path) stay apart.
  let mut linked: FxHashMap<(usize, usize), usize> = FxHashMap::default();
  for (&p, col) in &at_pt {
    let mut class: Vec<usize> = (0..col.len()).collect();
    for &ei in &incident[&p] {
      let &[a, b] = &edges[ei].regions[..] else {
        continue;
      };
      let ix = |r: usize| col.iter().position(|c| c.0 == r);
      if let (Some(a), Some(b)) = (ix(a), ix(b)) {
        if (col[a].1 - col[b].1).norm() <= eps {
          let (a, b) = (root(&mut class, a), root(&mut class, b));
          class[a.max(b)] = a.min(b);
        }
      }
    }
    for (i, c) in col.iter().enumerate() {
      linked.insert((p, c.0), root(&mut class, i));
    }
  }
  let mut junctions: FxHashMap<usize, Junction> = FxHashMap::default();
  // (point, the regions around it, the edges around it: `regions[k]` lies between `edges[k]` and
  // `edges[k + 1]`).
  let mut fans: Vec<(usize, Vec<usize>, Vec<usize>)> = Vec::new();
  for (&p, col) in at_pt.iter().filter(|(_, col)| col.len() >= 3) {
    let mut inc = incident[&p].clone();
    let n = inc.len();
    if n != col.len() || inc.iter().any(|&ei| edges[ei].regions.len() != 2) {
      continue;
    }
    let ang = |ei: &usize| {
      let e = &edges[*ei];
      let d = pts[if e.a == p { e.b } else { e.a }] - pts[p];
      d.y.atan2(d.x)
    };
    inc.sort_by(|a, b| ang(a).total_cmp(&ang(b)));
    // `around[k]` lies between walls `inc[k]` and `inc[k + 1]`.
    let around: Option<Vec<&(usize, Vec3, f32)>> = (0..n)
      .map(|k| {
        let (a, b) = (&edges[inc[k]].regions, &edges[inc[(k + 1) % n]].regions);
        let mut common = a.iter().filter(|r| b.contains(r));
        let r = *common.next()?;
        common
          .next()
          .is_none()
          .then(|| col.iter().find(|c| c.0 == r))?
      })
      .collect();
    let Some(around) = around else { continue };
    // Across an embed kink the columns fan out instead of sharing a fiber: the walls between
    // neighbours leave a polygon open, capped once they are in.
    let dirs = &fiber[&p];
    if dirs
      .iter()
      .any(|d| d.cross(&dirs[0]).norm() > 1e-3 * d.norm() * dirs[0].norm())
    {
      fans.push((p, around.iter().map(|c| c.0).collect(), inc));
      continue;
    }
    let mut levels: Vec<(f32, Vec3)> = around.iter().map(|c| (c.2, c.1)).collect();
    levels.sort_by(|a, b| a.0.total_cmp(&b.0));
    levels.dedup_by(|b, a| b.0 - a.0 <= eps);
    let lvl: Vec<usize> = (around.iter())
      .map(|c| levels.iter().rposition(|l| l.0 <= c.2 + eps).unwrap_or(0))
      .collect();
    let mut class: Vec<usize> = (0..levels.len() * n).collect();
    let mut join = |a: usize, b: usize| {
      let (a, b) = (root(&mut class, a), root(&mut class, b));
      class[a.max(b)] = a.min(b);
    };
    for k in 0..n {
      join(lvl[k] * n + k, lvl[k] * n + (k + 1) % n);
    }
    for j in 0..levels.len() - 1 {
      let solid = |k: usize| lvl[k % n] > j;
      for s in (0..n).filter(|&s| solid(s) && !solid(s + n - 1)) {
        let t = (s..s + n).find(|&t| !solid(t + 1)).unwrap();
        for l in [j, j + 1] {
          join(l * n + s, l * n + (t + 1) % n);
        }
      }
    }
    let walls = (0..n)
      .map(|k| {
        let (from, to) = (lvl[(k + n - 1) % n], lvl[k]);
        let span: Vec<usize> = if from <= to {
          (from..=to).collect()
        } else {
          (to..=from).rev().collect()
        };
        let chain = span.iter().map(|l| root(&mut class, l * n + k)).collect();
        (inc[k], (around[(k + n - 1) % n].0, chain))
      })
      .collect();
    let of = (0..n)
      .map(|k| (around[k].0, root(&mut class, lvl[k] * n + k)))
      .collect();
    junctions.insert(
      p,
      Junction {
        of,
        walls,
        pos: (0..levels.len() * n).map(|c| levels[c / n].1).collect(),
      },
    );
  }

  let mut mesh = LinkedMesh::default();
  let mut top_v: FxHashMap<Slot, VertexKey> = FxHashMap::default();
  let mut off_v: FxHashMap<Slot, Vec<(usize, VertexKey)>> = FxHashMap::default();
  let mut fused: FxHashMap<VertexKey, (Vec3, f32)> = FxHashMap::default();
  // Crease vertices: (domain point, guard bits, on the top cap).
  let mut cv: FxHashMap<VertexKey, (Vec2, u16, bool)> = FxHashMap::default();
  let mut junction_v: FxHashMap<(usize, usize), VertexKey> = FxHashMap::default();
  for (&p, j) in &junctions {
    for &c in j.of.values().chain(j.walls.values().flat_map(|w| &w.1)) {
      junction_v
        .entry((p, c))
        .or_insert_with(|| mesh.vertices.insert(Vertex::new(j.pos[c])));
    }
  }
  let mut caps: FxHashMap<VertexKey, CapVert> = (junction_v.iter())
    .map(|(&(p, _), &vk)| {
      let cap = CapVert {
        uv: pts[p],
        region: Some(at_pt[&p][0].0),
        owner: at_pt[&p][0].0,
        crease: 0,
      };
      (vk, cap)
    })
    .collect();
  let (mut top_faces, mut off_faces) = (FxHashSet::default(), FxHashSet::default());
  let mut rail_vk: Vec<Vec<Vec<(VertexKey, VertexKey)>>> = Vec::with_capacity(regs.len());
  for (r, reg) in regs.iter().enumerate() {
    let mut tmap: Vec<Option<VertexKey>> = vec![None; reg.top_uvs.len()];
    let mut omap: Vec<Option<VertexKey>> = vec![None; reg.off_uvs.len()];
    let mut rvs = Vec::with_capacity(reg.rings.len());
    for (ring, keys) in reg.rings.iter().zip(&keys[r]) {
      let mut rv = Vec::with_capacity(ring.rail.len());
      for (&(ti, oi), &slot) in ring.rail.iter().zip(keys) {
        let tp = reg.top.vertices[VertexKey::dense(ti as u32)].position;
        let tv = *top_v
          .entry(slot)
          .or_insert_with(|| mesh.vertices.insert(Vertex::new(tp)));
        let op = reg.off.vertices[VertexKey::dense(oi as u32)].position;
        let force = matches!(slot, Slot::Dense(ei, _) | Slot::Extra(ei, ..) if kink[ei]);
        let list = off_v.entry(slot).or_default();
        let placed = match slot {
          Slot::Pt(p) => junctions.get(&p).map(|j| junction_v[&(p, j.of[&r])]),
          _ => None,
        };
        let ov = match placed.or_else(|| {
          (list.iter())
            .find(|&&(r2, vk)| {
              let apart = matches!(slot, Slot::Pt(p) if linked[&(p, r)] != linked[&(p, r2)]);
              r2 != r && !apart && (force || (mesh.vertices[vk].position - op).norm() <= eps)
            })
            .map(|&(_, vk)| {
              let acc = fused.entry(vk).or_insert((mesh.vertices[vk].position, 1.));
              acc.0 += op;
              acc.1 += 1.;
              vk
            })
        }) {
          Some(vk) => vk,
          None => mesh.vertices.insert(Vertex::new(op)),
        };
        list.push((r, ov));
        tmap[ti] = Some(tv);
        omap[oi] = Some(ov);
        rv.push((tv, ov));
      }
      rvs.push(rv);
    }
    let mut remap = |map: &mut Vec<Option<VertexKey>>, m: &LinkedMesh<()>, i: usize| {
      *map[i].get_or_insert_with(|| {
        mesh
          .vertices
          .insert(Vertex::new(m.vertices[VertexKey::dense(i as u32)].position))
      })
    };
    let top_tris: Vec<[VertexKey; 3]> = reg
      .top
      .faces
      .values()
      .map(|f| {
        f.vertices
          .map(|vk| remap(&mut tmap, &reg.top, vk.ix() as usize))
      })
      .collect();
    let off_tris: Vec<[VertexKey; 3]> = reg
      .off
      .faces
      .values()
      .map(|f| {
        f.vertices
          .map(|vk| remap(&mut omap, &reg.off, vk.ix() as usize))
      })
      .collect();
    for (map, uvs, crease, top) in [
      (&tmap, &reg.top_uvs, &reg.top_crease, true),
      (&omap, &reg.off_uvs, &reg.off_crease, false),
    ] {
      for (vk, uv) in map.iter().zip(uvs) {
        let Some(vk) = *vk else { continue };
        let cap = caps.entry(vk).or_insert(CapVert {
          uv: *uv,
          region: (!top).then_some(r),
          owner: r,
          crease: 0,
        });
        if let Some(&b) = crease.get(&uv_bits(*uv)) {
          cap.crease |= b;
          cv.entry(vk).or_insert((*uv, 0, top)).1 |= b;
        }
      }
    }
    top_faces.extend(
      top_tris
        .into_iter()
        .map(|[a, b, c]| mesh.add_face([c, b, a], ())),
    );
    off_faces.extend(off_tris.into_iter().map(|vs| mesh.add_face(vs, ())));
    rail_vk.push(rvs);
  }
  for (vk, (sum, n)) in fused {
    mesh.vertices[vk].position = sum / n;
  }

  // Each edge's slots in `a → b` order, read off the first ring that runs along it.
  let mut edge_slots: Vec<Vec<Slot>> = vec![Vec::new(); edges.len()];
  for (ring, keys) in (regs.iter().zip(&keys)).flat_map(|(reg, keys)| reg.rings.iter().zip(keys)) {
    let n = keys.len();
    for (s, &(ei, _, fwd)) in ring.segs.iter().enumerate() {
      if s > 0 && ring.segs[s - 1].0 == ei || !edge_slots[ei].is_empty() {
        continue;
      }
      let end = (s..ring.segs.len())
        .find(|&t| ring.segs[t].0 != ei)
        .map_or(n, |t| ring.anchors[t]);
      let mut slots: Vec<Slot> = (ring.anchors[s]..=end).map(|i| keys[i % n]).collect();
      if !fwd {
        slots.reverse();
      }
      edge_slots[ei] = slots;
    }
  }
  let mut rails: Vec<Rail> = Vec::with_capacity(chains.len());
  let mut rail_slot: FxHashMap<(usize, VertexKey), usize> = FxHashMap::default();
  let mut edge_rail: FxHashMap<usize, usize> = FxHashMap::default();
  for (ids, closed) in chains {
    let n = ids.len();
    let mut slots: Vec<Slot> = Vec::new();
    for k in 0..if *closed { n } else { n - 1 } {
      let (p, q) = (ids[k], ids[(k + 1) % n]);
      let Some(&ei) = edge_ix.get(&(p.min(q), p.max(q))) else {
        continue;
      };
      edge_rail.entry(ei).or_insert(rails.len());
      let es = &edge_slots[ei];
      slots.pop();
      if p == edges[ei].a {
        slots.extend(es);
      } else {
        slots.extend(es.iter().rev());
      }
    }
    if *closed {
      slots.pop();
    }
    for (k, slot) in slots.iter().enumerate() {
      let on_wall = (top_v.get(slot).into_iter().copied())
        .chain(off_v.get(slot).into_iter().flatten().map(|v| v.1))
        .chain(match slot {
          Slot::Pt(p) if junctions.contains_key(p) => (junction_v
            .iter()
            .filter(|(k, _)| k.0 == *p)
            .map(|(_, &vk)| vk))
          .collect(),
          _ => Vec::new(),
        });
      for vk in on_wall {
        rail_slot.insert((rails.len(), vk), k);
      }
    }
    rails.push(Rail {
      closed: *closed,
      top: slots.iter().filter_map(|s| top_v.get(s).copied()).collect(),
    });
  }
  let mut wall_rail: FxHashMap<FaceKey, usize> = FxHashMap::default();
  let mut on_rail = |ei: usize, faces: Vec<FaceKey>| {
    if let Some(&rail) = edge_rail.get(&ei) {
      wall_rail.extend(faces.into_iter().map(|f| (f, rail)));
    }
  };

  let pos = |mesh: &LinkedMesh<()>, vk: VertexKey| mesh.vertices[vk].position;
  let top_mask = ((1u32 << cr.n_embed.min(16)) - 1) as u16;
  let mut sharp: Vec<[VertexKey; 2]> = Vec::new();
  // Per (edge, slot) the join's rows, from the edge's first region to its second.
  let mut joins: FxHashMap<(usize, Slot), Vec<VertexKey>> = FxHashMap::default();
  // A region that touches a point twice has a column per visit there: the one across an edge is
  // the visit that runs along that edge.
  let across = |other: usize, ei: usize, slot: Slot| -> Option<VertexKey> {
    (regs[other]
      .rings
      .iter()
      .zip(&rail_vk[other])
      .zip(&keys[other]))
    .find_map(|((g, vk), ks)| {
      let m = g.anchors.len();
      (0..m)
        .find(|&s| {
          ks[g.anchors[s]] == slot && (g.segs[s].0 == ei || g.segs[(s + m - 1) % m].0 == ei)
        })
        .map(|s| vk[g.anchors[s]].1)
    })
  };
  for (r, ring, rail_vk, keys) in regs.iter().enumerate().flat_map(|(r, reg)| {
    (reg.rings.iter().zip(&rail_vk[r]).zip(&keys[r])).map(move |((g, v), k)| (r, g, v, k))
  }) {
    let n = ring.rail.len();
    let chain = |mesh: &LinkedMesh<()>, i: usize| -> Option<Vec<VertexKey>> {
      let (t, own) = rail_vk[i];
      let (pt, dir) = (pos(mesh, t), pos(mesh, own) - pos(mesh, t));
      let mut others: Vec<(f32, VertexKey)> = Vec::new();
      for &(_, vk) in &off_v[&keys[i]] {
        let d = pos(mesh, vk) - pt;
        if vk == own || others.iter().any(|o| o.1 == vk) {
          continue;
        }
        // A column leaning away (across an embed kink) isn't on this wall.
        if d.norm() < dir.norm() && d.cross(&dir).norm() <= 1e-3 * d.norm() * dir.norm() {
          others.push((d.norm(), vk));
        }
      }
      others.sort_by(|a, b| a.0.total_cmp(&b.0));
      Some(
        std::iter::once(t)
          .chain(others.into_iter().map(|o| o.1))
          .chain(std::iter::once(own))
          .collect(),
      )
    };
    let mut s = 0;
    for i in 0..n {
      while s + 1 < ring.anchors.len() && ring.anchors[s + 1] <= i {
        s += 1;
      }
      let ei = ring.segs[s].0;
      let k = (i + 1) % n;
      if edges[ei].regions.len() == 1 {
        let (Some(l), Some(rr)) = (chain(&mesh, i), chain(&mesh, k)) else {
          return Ok(None);
        };
        on_rail(ei, add_oriented(&mut mesh, &l, &rr));
        sharp.push([l[0], rr[0]]);
        sharp.push([l[l.len() - 1], rr[rr.len() - 1]]);
        for (c, j) in [(&l, i), (&rr, k)] {
          if off_v[&keys[j]].len() > 1 || cv.contains_key(&c[0]) {
            sharp.extend(c.windows(2).map(|w| [w[0], w[1]]));
          }
        }
      } else if r == edges[ei].regions[0] {
        let other = edges[ei].regions[1];
        let mut at = |mesh: &mut LinkedMesh<()>, i: usize| -> Vec<VertexKey> {
          if let Some((p, (first, chain))) = match keys[i] {
            Slot::Pt(p) => junctions.get(&p).and_then(|j| Some((p, j.walls.get(&ei)?))),
            _ => None,
          } {
            let mut vs: Vec<VertexKey> = chain.iter().map(|&c| junction_v[&(p, c)]).collect();
            vs.dedup();
            if *first != r {
              vs.reverse();
            }
            return vs;
          }
          let (top, own) = rail_vk[i];
          let theirs = across(other, ei, keys[i])
            .or_else(|| {
              (off_v[&keys[i]].iter())
                .find(|&&(r2, _)| r2 == other)
                .map(|&(_, vk)| vk)
            })
            .unwrap_or(own);
          if theirs == own {
            return vec![own];
          }
          let (t, a, b) = (pos(mesh, top), pos(mesh, own), pos(mesh, theirs));
          let (da, db) = (a - t, b - t);
          // Two caps at one depth meet in a line; across a thickness jump there is only the wall.
          let level = (da.norm() - db.norm()).abs() <= 1e-3 * da.norm().max(db.norm());
          if join == Join::Bevel || !level || da.cross(&db).norm() <= 1e-3 * da.norm() * db.norm() {
            return vec![own, theirs];
          }
          let rows = joins.entry((ei, keys[i])).or_insert_with(|| {
            let radius = 0.5 * (da.norm() + db.norm());
            let at: Vec<Vec3> = match join {
              // Where the two caps' planes meet above the kink.
              Join::Miter => {
                vec![displace::miter([da, db].into_iter().map(|d| (d.normalize(), 1.))) * radius]
              }
              _ => {
                let angle = da.angle(&db);
                let n = (angle / (std::f32::consts::PI / 8.)).ceil().max(2.) as usize;
                (1..n)
                  .map(|k| {
                    let (a, b) = (
                      (1. - k as f32 / n as f32) * angle,
                      k as f32 / n as f32 * angle,
                    );
                    (da.normalize() * a.sin() + db.normalize() * b.sin()) * (radius / angle.sin())
                  })
                  .collect()
              }
            };
            (at
              .into_iter()
              .map(|d| mesh.vertices.insert(Vertex::new(t + d))))
            .collect()
          });
          let mut chain = vec![own];
          chain.extend(rows.iter().copied());
          chain.push(theirs);
          chain
        };
        let (l, rr) = (at(&mut mesh, i), at(&mut mesh, k));
        // An embed kink: the top surface creases along the border, the offset along the join.
        let bent = |c: &[VertexKey], j: usize| {
          let t = pos(&mesh, rail_vk[j].0);
          let (a, b) = (pos(&mesh, c[0]) - t, pos(&mesh, c[c.len() - 1]) - t);
          a.cross(&b).norm() > 1e-3 * a.norm() * b.norm()
        };
        if bent(&l, i) || bent(&rr, k) {
          let ends = [rail_vk[i].0, rail_vk[k].0];
          sharp.push(ends);
          // A crease's end points sit on no guard root of their own.
          let bits = (cr.edge_bits)(caps[&ends[0]].uv, caps[&ends[1]].uv, top_mask);
          for v in ends {
            caps.get_mut(&v).unwrap().crease |= bits;
          }
          if join == Join::Miter && l.len() == 3 && rr.len() == 3 {
            sharp.push([l[1], rr[1]]);
          }
        }
        if l.len() + rr.len() > 2 {
          on_rail(ei, add_oriented(&mut mesh, &l, &rr));
          sharp.push([l[l.len() - 1], rr[rr.len() - 1]]);
          for c in [&l, &rr].into_iter().filter(|c| c.len() > 2) {
            sharp.extend(c.windows(2).map(|w| [w[0], w[1]]));
          }
        }
        sharp.push([l[0], rr[0]]);
      }
    }
  }
  // Where borders meet across embed kinks the columns fan out.  Each run of regions at one depth
  // is one cap corner: mitered, it closes onto the point where the run's planes meet; bevelled,
  // onto the polygon of its columns.  Between runs (a thickness jump through the junction) the
  // wall's end is whatever stays open, filled below.
  for (p, regions, inc) in fans {
    let (top, cols) = (pos(&mesh, top_v[&Slot::Pt(p)]), &off_v[&Slot::Pt(p)]);
    let vk: Option<Vec<VertexKey>> = (regions.iter())
      .map(|r| cols.iter().find(|c| c.0 == *r).map(|c| c.1))
      .collect();
    let Some(vk) = vk else { continue };
    let n = vk.len();
    let col_dirs: Vec<Vec3> = vk.iter().map(|&v| pos(&mesh, v) - top).collect();
    let dir = |k: usize| col_dirs[k % n];
    let level = |a: usize, b: usize| {
      (dir(a).norm() - dir(b).norm()).abs() <= 1e-3 * dir(a).norm().max(dir(b).norm())
    };
    let starts: Vec<usize> = (0..n).filter(|&k| !level(k + n - 1, k)).collect();
    let runs: Vec<(usize, usize)> = match starts.len() {
      0 => vec![(0, n)],
      m => (0..m)
        .map(|i| (starts[i], (starts[(i + 1) % m] + n - starts[i] - 1) % n + 1))
        .collect(),
    };
    for (s, len) in runs {
      let closed = starts.is_empty();
      let mut seq: Vec<VertexKey> = Vec::new();
      let mut dirs: Vec<Vec3> = Vec::new();
      for k in (s..s + len).map(|k| k % n) {
        seq.push(vk[k]);
        let d = dir(k);
        if dirs
          .iter()
          .all(|e| e.cross(&d).norm() > 1e-3 * e.norm() * d.norm())
        {
          dirs.push(d);
        }
        if closed || k != (s + len - 1) % n {
          let ei = inc[(k + 1) % n];
          if let Some(rows) = joins.get(&(ei, Slot::Pt(p))) {
            if edges[ei].regions[0] == regions[k] {
              seq.extend(rows);
            } else {
              seq.extend(rows.iter().rev());
            }
          }
        }
      }
      seq.dedup();
      if closed && seq.len() > 1 && seq[0] == seq[seq.len() - 1] {
        seq.pop();
      }
      if dirs.len() < 3 || seq.len() < 3 {
        continue;
      }
      if join != Join::Bevel {
        let t = dirs.iter().map(|d| d.norm()).sum::<f32>() / dirs.len() as f32;
        let m = match join {
          Join::Miter => displace::miter(dirs.iter().map(|d| (d.normalize(), 1.))),
          _ => dirs.iter().map(|d| d.normalize()).sum::<Vec3>().normalize(),
        };
        let c = mesh.vertices.insert(Vertex::new(top + m * t));
        for j in 0..seq.len() - !closed as usize {
          let (a, b) = (seq[j], seq[(j + 1) % seq.len()]);
          let flip = has_directed(&mesh, a, b);
          mesh.add_face(if flip { [c, b, a] } else { [c, a, b] }, ());
        }
      } else {
        let flip = has_directed(&mesh, seq[0], seq[1]);
        for j in 1..seq.len() - 1 {
          let [a, b, c] = [seq[0], seq[j], seq[j + 1]];
          mesh.add_face(if flip { [a, c, b] } else { [a, b, c] }, ());
        }
      }
    }
  }
  let mut next: FxHashMap<VertexKey, VertexKey> = FxHashMap::default();
  for e in mesh.edges.values().filter(|e| e.faces.len() == 1) {
    let vs = mesh.faces[e.faces[0]].vertices;
    let i = (0..3).find(|&i| !e.vertices.contains(&vs[i])).unwrap();
    if next.insert(vs[(i + 2) % 3], vs[(i + 1) % 3]).is_some() {
      return Ok(None);
    }
  }
  while let Some(&start) = next.keys().next() {
    let mut hole = vec![start];
    while let Some(v) = next.remove(hole.last().unwrap()) {
      if v != start {
        hole.push(v);
      }
    }
    for k in 1..hole.len().saturating_sub(1) {
      mesh.add_face([hole[0], hole[k], hole[k + 1]], ());
    }
  }
  for ek in mesh.edges.keys().collect::<Vec<_>>() {
    let [a, b] = mesh.edges[ek].vertices;
    let (Some(&(ua, ba, ta)), Some(&(ub, bb, tb))) = (cv.get(&a), cv.get(&b)) else {
      continue;
    };
    let common = ba & bb & if ta { top_mask } else { !0 };
    if ta == tb && common != 0 && (cr.edge_bits)(ua, ub, common) != 0 {
      mesh.edges[ek].sharp = true;
    }
  }
  for [a, b] in sharp {
    if let Some(ek) = mesh.get_edge_key([a, b]) {
      mesh.edges[ek].sharp = true;
    }
  }
  Ok(Some(RegionSolid {
    mesh,
    stats,
    top_faces,
    off_faces,
    wall_rail,
    caps,
    rails,
    rail_slot,
    psi: FxHashMap::default(),
    phi: FxHashMap::default(),
  }))
}
