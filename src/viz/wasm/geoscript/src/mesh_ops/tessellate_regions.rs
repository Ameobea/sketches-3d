//! Two-cap solid over a domain partitioned along feature curves
//! (docs/field-region-split-design.md): every boundary edge is densified once against all regions
//! sharing it, each region is refined by the unchanged per-cap machinery, shared rails are
//! conformed slot-for-slot, and the solid is assembled by slot identity — one top rim everywhere (φ
//! is shared), one offset rim where the regions' offset caps meet (kink) or two rims joined by a
//! wall strip (jump).  Creases inside a region get the unsplit path's rung-1 treatment.

use std::{cell::RefCell, rc::Rc};

use fxhash::FxHashMap;
use mesh::{
  linked_mesh::{DisplacementNormalMethod, EdgeSplitPos, Vec3, Vertex, VertexKey},
  LinkedMesh,
};

use super::tessellate_polygon::{
  cap_border, conform_ring_pair, densify_segment_under_embed, domain_scales, flatten_paths,
  refine_cap, segment_guard_roots, uv_bits, walk_boundary_ring, CreaseUvs, GuardEval, RefineEnv,
  RefineStats, SurfPt, SurfSel, RING_SNAP_T,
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

fn add_oriented(mesh: &mut LinkedMesh<()>, l: &[VertexKey], r: &[VertexKey]) {
  let flip = has_directed(mesh, l[0], r[0]);
  for [a, b, c] in zipper(l, r) {
    mesh.add_face(if flip { [c, b, a] } else { [a, b, c] }, ());
  }
}

/// `regions` are an outer loop plus hole loops each, of indices into `pts`; neighbouring regions
/// share edges (same index pairs), outer edges belong to one region.  `offsets[r]` is region `r`'s
/// offset surface, and `quiet[r]` flags the guards to ignore inside it.
/// `Ok(None)` when a topology precondition fails; the caller falls back to the unsplit path.
pub fn tessellate_regions_two_caps(
  pts: &[Vec2],
  regions: &[Vec<Vec<usize>>],
  flipped: bool,
  tol: f32,
  embed: Surf,
  offsets: &[Surf],
  cr: &Creases,
  quiet: &[Vec<bool>],
) -> Result<Option<(LinkedMesh<()>, RefineStats)>, ErrorStack> {
  let top_guards = |uv: Vec2| {
    let mut v = (cr.guards)(uv)?;
    v.truncate(cr.n_embed);
    Some(v)
  };
  let top_guards: Option<GuardEval> = (cr.n_embed > 0).then_some(&top_guards);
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
    .map(|&off| RegionProbe {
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
    let (mut top, mut top_uvs, st) = refine_cap(&env, SurfSel::Top, top_guards, &mut top_crease)?;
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

  let mut mesh = LinkedMesh::default();
  let mut top_v: FxHashMap<Slot, VertexKey> = FxHashMap::default();
  let mut off_v: FxHashMap<Slot, Vec<(usize, VertexKey)>> = FxHashMap::default();
  let mut fused: FxHashMap<VertexKey, (Vec3, f32)> = FxHashMap::default();
  // Crease vertices: (domain point, guard bits, on the top cap).
  let mut cv: FxHashMap<VertexKey, (Vec2, u16, bool)> = FxHashMap::default();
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
        let ov = match list
          .iter()
          .find(|&&(r2, vk)| r2 != r && (force || (mesh.vertices[vk].position - op).norm() <= eps))
        {
          Some(&(_, vk)) => {
            let acc = fused.entry(vk).or_insert((mesh.vertices[vk].position, 1.));
            acc.0 += op;
            acc.1 += 1.;
            vk
          }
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
    let top_faces: Vec<[VertexKey; 3]> = reg
      .top
      .faces
      .values()
      .map(|f| {
        f.vertices
          .map(|vk| remap(&mut tmap, &reg.top, vk.ix() as usize))
      })
      .collect();
    let off_faces: Vec<[VertexKey; 3]> = reg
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
        if let (Some(vk), Some(&b)) = (vk, crease.get(&uv_bits(*uv))) {
          cv.entry(*vk).or_insert((*uv, 0, top)).1 |= b;
        }
      }
    }
    for [a, b, c] in top_faces {
      mesh.add_face([c, b, a], ());
    }
    for vs in off_faces {
      mesh.add_face(vs, ());
    }
    rail_vk.push(rvs);
  }
  for (vk, (sum, n)) in fused {
    mesh.vertices[vk].position = sum / n;
  }

  let pos = |mesh: &LinkedMesh<()>, vk: VertexKey| mesh.vertices[vk].position;
  let mut sharp: Vec<[VertexKey; 2]> = Vec::new();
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
        if d.dot(&dir) < 0. {
          return None;
        }
        if d.norm() < dir.norm() {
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
        add_oriented(&mut mesh, &l, &rr);
        sharp.push([l[0], rr[0]]);
        sharp.push([l[l.len() - 1], rr[rr.len() - 1]]);
        for (c, j) in [(&l, i), (&rr, k)] {
          if off_v[&keys[j]].len() > 1 || cv.contains_key(&c[0]) {
            sharp.extend(c.windows(2).map(|w| [w[0], w[1]]));
          }
        }
      } else if r == edges[ei].regions[0] {
        let other = edges[ei].regions[1];
        let at = |i: usize| -> Vec<VertexKey> {
          let own = rail_vk[i].1;
          let theirs = off_v[&keys[i]]
            .iter()
            .find(|&&(r2, _)| r2 == other)
            .map(|&(_, vk)| vk)
            .unwrap_or(own);
          if theirs == own {
            vec![own]
          } else {
            vec![own, theirs]
          }
        };
        let (l, rr) = (at(i), at(k));
        if l.len() + rr.len() > 2 {
          add_oriented(&mut mesh, &l, &rr);
          sharp.push([l[l.len() - 1], rr[rr.len() - 1]]);
        }
        sharp.push([l[0], rr[0]]);
      }
    }
  }
  let top_mask = ((1u32 << cr.n_embed.min(16)) - 1) as u16;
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
  Ok(Some((mesh, stats)))
}
