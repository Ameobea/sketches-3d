use std::rc::Rc;

use fxhash::FxHashMap;
use mesh::{
  bvh::{SyncBvh, TriBvh},
  linked_mesh::{Vec3, VertexKey},
  LinkedMesh,
};

use crate::{
  mesh_ops::refine::{refine_region_with, FieldSampler, Lanes, Refine, Site},
  par::par_map,
  ErrorStack, MeshHandle,
};

/// Sites per claimed chunk: each is a few hundred rays, so this stays well above the claim cost.
const AO_GRAIN: usize = 16;

pub struct AoParams {
  pub samples: usize,
  pub max_dist: f32,
  /// Ray origins start this far along the normal so a vertex's own faces can't self-occlude.
  pub bias: f32,
  /// Exponent on the escaped fraction: open stays 1, partial occlusion deepens toward 0.
  pub intensity: f32,
}

/// Cosine-weighted hemisphere sample set (Malley's method over a Hammersley sequence) in a local
/// frame: `(x, y, z)` with `z` along the normal. Rotated per vertex about `z` so neighbours don't
/// share one pattern.
fn hemisphere_set(samples: usize) -> Vec<[f32; 3]> {
  (0..samples)
    .map(|i| {
      let u = (i as f32 + 0.5) / samples as f32;
      let v = (i as u32).reverse_bits() as f32 / u32::MAX as f32;
      let phi = std::f32::consts::TAU * v;
      let r = u.sqrt();
      [r * phi.cos(), r * phi.sin(), (1. - u).sqrt()]
    })
    .collect()
}

fn tangent_frame(n: Vec3) -> (Vec3, Vec3) {
  let helper = if n.x.abs() > 0.9 {
    Vec3::y()
  } else {
    Vec3::x()
  };
  let t = n.cross(&helper).normalize();
  (t, n.cross(&t))
}

fn hash_rot(i: usize) -> f32 {
  let mut h = (i as u32).wrapping_mul(0x9E37_79B9);
  h ^= h >> 16;
  h = h.wrapping_mul(0x85EB_CA6B);
  h ^= h >> 13;
  h as f32 / u32::MAX as f32 * std::f32::consts::TAU
}

pub(crate) fn occluder_bvhs(src: &MeshHandle, occluders: &[Rc<MeshHandle>]) -> Vec<Rc<TriBvh>> {
  std::iter::once(src)
    .chain(occluders.iter().map(|o| &**o))
    .map(|m| m.get_or_create_bvh())
    .collect()
}

pub(crate) struct Sampler<'a> {
  bvhs: Vec<SyncBvh<'a>>,
  set: Vec<[f32; 3]>,
  all: Vec<usize>,
  params: &'a AoParams,
}

impl<'a> Sampler<'a> {
  pub(crate) fn new(bvhs: &'a [Rc<TriBvh>], params: &'a AoParams) -> Self {
    Self {
      bvhs: bvhs.iter().map(|b| b.shared()).collect(),
      set: hemisphere_set(params.samples),
      all: (0..params.samples).collect(),
      params,
    }
  }

  /// Fraction of cosine-weighted hemisphere rays from world-space `origin` around unit `n` that
  /// escape every BVH within `max_dist`; `seed` picks the sample set's rotation.
  pub(crate) fn ao(&self, seed: usize, origin: Vec3, n: Vec3) -> f32 {
    self.ao_rot(hash_rot(seed), origin, n)
  }

  /// Whether nothing rises above the tangent plane within range, i.e. every ray would escape.
  pub(crate) fn open_above(&self, origin: Vec3, n: Vec3) -> bool {
    let p = self.params;
    let origin = origin + n * p.bias;
    !self
      .bvhs
      .iter()
      .any(|bvh| bvh.any_above_plane(&origin, &n, p.max_dist))
  }

  /// Number of the sample set's rays at `idx` (rotated by `rot` about the normal) that escape.
  pub(crate) fn escaped(&self, rot: f32, origin: Vec3, n: Vec3, idx: &[usize]) -> u32 {
    let p = self.params;
    let origin = origin + n * p.bias;
    let (t, b) = tangent_frame(n);
    let (rs, rc) = rot.sin_cos();
    idx
      .chunks(64)
      .map(|chunk| {
        let mut dirs = [Vec3::zeros(); 64];
        for (d, &i) in dirs.iter_mut().zip(chunk) {
          let [x, y, z] = self.set[i];
          *d = t * (x * rc - y * rs) + b * (x * rs + y * rc) + n * z;
        }
        let all = if chunk.len() == 64 {
          u64::MAX
        } else {
          (1u64 << chunk.len()) - 1
        };
        self
          .bvhs
          .iter()
          .fold(all, |mask, bvh| {
            bvh.escaping_mask(&origin, &dirs[..chunk.len()], p.max_dist, mask)
          })
          .count_ones()
      })
      .sum()
  }

  /// `rot` rotates the sample set about the normal.
  pub(crate) fn ao_rot(&self, rot: f32, origin: Vec3, n: Vec3) -> f32 {
    if self.open_above(origin, n) {
      return 1.;
    }
    self.shape(self.escaped(rot, origin, n, &self.all) as f32 / self.params.samples as f32)
  }

  pub(crate) fn shape(&self, ao: f32) -> f32 {
    match self.params.intensity {
      1. => ao,
      k => crate::dmath::powf(ao, k),
    }
  }
}

/// Probes seeded by position, so a value doesn't depend on when it was asked for.
struct Probes<'a, F>(&'a Sampler<'a>, F);

impl<F: Fn(&LinkedMesh<()>, Vec3, &Site) -> (usize, Vec3, Vec3)> FieldSampler for Probes<'_, F> {
  fn batched(&self) -> bool {
    true
  }

  fn sample(&mut self, m: &LinkedMesh<()>, p: Vec3, site: Site) -> Result<Lanes, ErrorStack> {
    let (seed, origin, n) = self.1(m, p, &site);
    Ok([self.0.ao(seed, origin, n), 0., 0., 0.])
  }

  fn batch(
    &mut self,
    m: &LinkedMesh<()>,
    probes: &[(Vec3, Site)],
  ) -> Result<Vec<Lanes>, ErrorStack> {
    let sites: Vec<_> = probes.iter().map(|(p, site)| self.1(m, *p, site)).collect();
    let sampler = self.0;
    let _sized = crate::par::sized(sites.len() as f32 * sampler.params.samples as f32 * 0.05);
    Ok(par_map(sites.len(), AO_GRAIN, |i| {
      let (seed, origin, n) = sites[i];
      [sampler.ao(seed, origin, n), 0., 0., 0.]
    }))
  }
}

/// Bakes AO for every vertex of `out` (a clone of `src.mesh`): 1 = fully open, 0 = buried. With
/// `refine`, edges are bisected wherever linear interpolation would misrepresent the field;
/// midpoint splits leave the surface unchanged, so `src`'s BVH stays valid throughout.
pub fn bake_ao(
  src: &MeshHandle,
  out: &mut LinkedMesh<()>,
  occluders: &[Rc<MeshHandle>],
  params: &AoParams,
  refine: Option<&Refine>,
) -> Result<FxHashMap<VertexKey, f32>, ErrorStack> {
  let bvhs = occluder_bvhs(src, occluders);
  let sampler = Sampler::new(&bvhs, params);

  let xf = src.transform;
  let linear = xf.fixed_view::<3, 3>(0, 0).into_owned();
  let normal_mat = linear
    .try_inverse()
    .map(|inv| inv.transpose())
    .unwrap_or(linear);
  let world = |p: Vec3| (xf * p.push(1.)).xyz();
  let world_n = |n: Vec3| {
    let w = normal_mat * n;
    let len = w.norm();
    if len > 1e-12 {
      w / len
    } else {
      Vec3::y()
    }
  };

  let keys: Vec<VertexKey> = out.vertices.keys().collect();
  let ix_of: FxHashMap<VertexKey, usize> = keys.iter().enumerate().map(|(i, &k)| (k, i)).collect();
  // Authored shading normals when complete; otherwise area-weighted face normals, which is all
  // the hemisphere orientation needs and avoids cloning the mesh for the crease-aware pass.
  let complete_shading =
    !out.shading_normals.is_empty() && out.shading_normals.len() == out.vertices.len();
  let mut normals: Vec<Vec3> = vec![Vec3::zeros(); keys.len()];
  if complete_shading {
    for (k, n) in out.shading_normals.iter() {
      normals[ix_of[&k]] = *n;
    }
  } else {
    for f in out.faces.values() {
      let [a, b, c] = f.vertices.map(|k| out.vertices[k].position);
      let n = (b - a).cross(&(c - a));
      for k in f.vertices {
        normals[ix_of[&k]] += n;
      }
    }
  }

  let sites: Vec<(Vec3, Vec3)> = (keys.iter().zip(&normals))
    .map(|(&k, &n)| (world(out.vertices[k].position), world_n(n)))
    .collect();
  let ao = {
    let _sized = crate::par::sized(sites.len() as f32 * params.samples as f32 * 0.05);
    par_map(sites.len(), AO_GRAIN, |i| {
      sampler.ao(i, sites[i].0, sites[i].1)
    })
  };
  let ao: FxHashMap<VertexKey, f32> = keys.iter().copied().zip(ao).collect();

  let Some(r) = refine else { return Ok(ao) };
  let mut vals: FxHashMap<VertexKey, [f32; 4]> =
    ao.into_iter().map(|(k, v)| (k, [v, 0., 0., 0.])).collect();
  let site = |m: &LinkedMesh<()>, p: Vec3, site: &Site| {
    let [x, y, z] = [p.x, p.y, p.z].map(f32::to_bits);
    (
      (x ^ y.rotate_left(11) ^ z.rotate_left(22)) as usize,
      world(p),
      world_n(site.normal(m)),
    )
  };
  let probes = Probes(&sampler, site);
  refine_region_with(out, &xf, &mut vals, r, None, None, None, probes)?;
  Ok(vals.into_iter().map(|(k, v)| (k, v[0])).collect())
}
