//! Bag-param idiom for per-vertex callbacks. After a builtin's fixed positional params a closure
//! may declare one map-destructured bag naming the per-vertex data it reads, e.g.
//! `|pos, normal, {color, uv, ix}|`. The bag is resolved to frame slots once per builtin call so
//! each per-vertex invoke writes values straight into the closure frame: no map is built, and
//! closures without a bag pay nothing extra.

use std::rc::Rc;

use fxhash::FxHashMap;

use mesh::{
  linked_mesh::{Channel, ChannelStore, Vec3, VertexKey},
  LinkedMesh,
};
use nalgebra::{Vector2, Vector4};
use smallvec::SmallVec;

use crate::{
  ast::DestructurePattern,
  mesh_ops::refine::Site,
  tex_vectorize::{param_slot_referenced, ScalarTally},
  Callable, ErrorStack, EvalCtx, Plane, Value, EMPTY_KWARGS,
};

/// The value a vectorized result's lanes stand for, given its plane count and int-ness.
pub fn lanes_value(planes: usize, int: bool, [x, y, z, w]: [f32; 4]) -> Value {
  match planes {
    1 if int => Value::Int(x as i64),
    1 => Value::Float(x),
    2 => Value::Vec2(Vector2::new(x, y)),
    3 => Value::Vec3(Vec3::new(x, y, z)),
    _ => Value::Vec4(Rc::new(Vector4::new(x, y, z, w))),
  }
}

fn fixed_value(arity: u8, v: Vec3) -> Value {
  match arity {
    1 => Value::Float(v.x),
    2 => Value::Vec2(Vector2::new(v.x, v.y)),
    _ => Value::Vec3(v),
  }
}

pub(crate) const IX_KEY: &str = "ix";

enum Source {
  Fixed(usize),
  Ix,
  Attr(String),
}

struct Plan {
  n_fixed: usize,
  bag: Vec<(usize, Source)>,
  ix_of: Option<FxHashMap<VertexKey, u32>>,
}

pub(crate) struct VertexCb<'a> {
  callable: &'a Rc<Callable>,
  /// `None` for non-closure callables, which get the plain positional invoke and no bag.
  plan: Option<Plan>,
  n_fixed: usize,
  scalar: ScalarTally<'a>,
}

impl<'a> VertexCb<'a> {
  /// `fixed` names the builtin's positional params in order; they double as bag keys.
  pub fn new(
    ctx: &'a EvalCtx,
    builtin: &str,
    callable: &'a Rc<Callable>,
    fixed: &[&str],
    mesh: &LinkedMesh<()>,
  ) -> Result<Self, ErrorStack> {
    let Callable::Closure(closure) = &**callable else {
      return Ok(Self {
        callable,
        plan: None,
        n_fixed: fixed.len(),
        scalar: ScalarTally::new(ctx, None),
      });
    };
    let params = &closure.params;
    let hint = || {
      let mut attrs: Vec<&str> = mesh.vertex_channels.keys().map(String::as_str).collect();
      attrs.sort_unstable();
      let example: Vec<&str> = attrs.iter().take(1).chain([&IX_KEY]).copied().collect();
      let fixed = fixed.join(", ");
      format!(
        "`{builtin}` callbacks take `|{fixed}|` plus an optional destructured attribute bag, e.g. \
         `|{fixed}, {{{}}}|`.  Available bag keys: {fixed}, {IX_KEY}{}{}",
        example.join(", "),
        if attrs.is_empty() { "" } else { ", " },
        attrs.join(", ")
      )
    };
    if params.len() > fixed.len() + 1 {
      return Err(ErrorStack::new(format!(
        "Too many callback parameters.  {}",
        hint()
      )));
    }
    let mut plan = Plan {
      n_fixed: params.len().min(fixed.len()),
      bag: Vec::new(),
      ix_of: None,
    };
    if params.len() == fixed.len() + 1 {
      let DestructurePattern::Map(pat) = &params[fixed.len()].ident else {
        return Err(ErrorStack::new(format!(
          "Callback parameter {} is the attribute bag and must be destructured.  {}",
          fixed.len() + 1,
          hint()
        )));
      };
      let slot0 = closure.resolved.param_slots[fixed.len()] as usize;
      // Slot order follows the resolver's `visit_idents` walk over this same map instance.
      for (off, (key, leaf)) in pat.iter().enumerate() {
        let name = ctx.with_resolved_sym(*key, |s| s.to_owned());
        if !matches!(leaf, DestructurePattern::Ident(..)) {
          return Err(ErrorStack::new(format!(
            "Attribute bag key `{name}` must bind to a plain name, not a nested pattern"
          )));
        }
        let src = if let Some(i) = fixed.iter().position(|f| *f == name) {
          Source::Fixed(i)
        } else if name == IX_KEY {
          plan
            .ix_of
            .get_or_insert_with(|| mesh.vertices.keys().zip(0u32..).collect());
          Source::Ix
        } else if mesh.vertex_channels.contains_key(&name) {
          Source::Attr(name)
        } else {
          return Err(ErrorStack::new(format!(
            "Unknown attribute bag key `{name}`.  {}",
            hint()
          )));
        };
        plan.bag.push((slot0 + off, src));
      }
    }
    Ok(Self {
      callable,
      plan: Some(plan),
      n_fixed: fixed.len(),
      scalar: ScalarTally::new(ctx, Some(callable)),
    })
  }

  /// Whether the callback can observe fixed param `i`, so callers can skip computing unused inputs.
  pub fn reads_fixed(&self, i: usize) -> bool {
    match &self.plan {
      None => true,
      Some(p) => {
        let Callable::Closure(c) = &**self.callable else {
          unreachable!()
        };
        let by_param = p.n_fixed > i
          && (!matches!(c.params[i].ident, DestructurePattern::Ident(..))
            || param_slot_referenced(c, c.resolved.param_slots[i] as usize));
        by_param
          || p
            .bag
            .iter()
            .any(|(_, s)| matches!(s, Source::Fixed(j) if *j == i))
      }
    }
  }

  /// Whether the bag reads anything that only exists at a vertex (`ix` or an attribute).
  pub fn reads_vertex_data(&self) -> bool {
    self.plan.as_ref().is_some_and(|p| {
      p.bag
        .iter()
        .any(|(_, s)| matches!(s, Source::Ix | Source::Attr(_)))
    })
  }

  /// Invoke at an arbitrary surface point; requires `!reads_vertex_data()`.
  pub fn invoke_fixed(&self, ctx: &EvalCtx, fixed: &[Value]) -> Result<Value, ErrorStack> {
    let Some(plan) = &self.plan else {
      return ctx.invoke_callable(self.callable, fixed, EMPTY_KWARGS);
    };
    let Callable::Closure(closure) = &**self.callable else {
      unreachable!()
    };
    let prefilled = plan
      .bag
      .iter()
      .map(|(slot, src)| match src {
        Source::Fixed(i) => (*slot, fixed[*i].clone()),
        _ => unreachable!("bag reads vertex data"),
      })
      .collect();
    let res =
      ctx.invoke_closure_prefilled(self.callable, closure, &fixed[..plan.n_fixed], prefilled);
    self.scalar.tick(res)
  }

  /// The callback at `n` arbitrary surface points as one vectorized pass (a plane per output
  /// channel, and whether it's an int), `fixed(i, j)` being fixed param `i` (of `arities[i]`
  /// components) at point `j`; `None` where the vectorizer can't run it. Requires
  /// `!reads_vertex_data()`.
  pub fn eval_points(
    &self,
    ctx: &EvalCtx,
    n: usize,
    arities: &[u8],
    fixed: impl Fn(usize, usize) -> Vec3,
  ) -> Option<Result<(Vec<Rc<Plane>>, bool), ErrorStack>> {
    let plan = self.plan.as_ref()?;
    let bag: Vec<_> = (plan.bag.iter())
      .map(|(slot, src)| match src {
        Source::Fixed(i) => (*slot as u16, *i as u8),
        _ => unreachable!("bag reads vertex data"),
      })
      .collect();
    let pack = || {
      let planes = (0..plan.n_fixed).flat_map(|i| {
        let fixed = &fixed;
        (0..arities[i] as usize)
          .map(move |c| Rc::new(Plane::adopt((0..n).map(|j| fixed(i, j)[c]).collect())))
      });
      Some(planes.collect())
    };
    let planes = crate::tex_vectorize::try_vectorized_vertex(
      ctx,
      self.callable,
      &arities[..plan.n_fixed],
      plan.n_fixed,
      &bag,
      None,
      n,
      pack,
    )?;
    Some(planes.and_then(|(planes, int)| {
      if ctx.tex_vectorize.verify.get() {
        self.verify_points(ctx, n, arities, &fixed, &planes)?;
      }
      Ok((planes, int))
    }))
  }

  /// `GEOSCRIPT_VECTORIZE_VERIFY`: every point's scalar result must match the planes bit-for-bit.
  fn verify_points(
    &self,
    ctx: &EvalCtx,
    n: usize,
    arities: &[u8],
    fixed: impl Fn(usize, usize) -> Vec3,
    planes: &[Rc<Plane>],
  ) -> Result<(), ErrorStack> {
    let same = |a: f32, b: f32| a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan();
    for j in 0..n {
      let args: SmallVec<[Value; 3]> = (arities.iter().enumerate())
        .map(|(i, &ar)| fixed_value(ar, fixed(i, j)))
        .collect();
      let lanes: SmallVec<[f32; 4]> = match self.invoke_fixed(ctx, &args)? {
        Value::Float(x) => [x].into_iter().collect(),
        Value::Int(x) => [x as f32].into_iter().collect(),
        Value::Vec2(v) => v.iter().copied().collect(),
        Value::Vec3(v) => v.iter().copied().collect(),
        Value::Vec4(v) => v.iter().copied().collect(),
        _ => SmallVec::new(),
      };
      if lanes.len() != planes.len() || !lanes.iter().zip(planes).all(|(&a, p)| same(a, p[j])) {
        return Err(ErrorStack::new(format!(
          "VECTORIZE_VERIFY: vectorized callback at point {j} gave {:?}, scalar {lanes:?}",
          planes.iter().map(|p| p[j]).collect::<Vec<_>>()
        )));
      }
    }
    Ok(())
  }

  /// `fixed` must hold every fixed param's value; bag attrs are read from `attrs_from` at `key`.
  pub fn invoke(
    &self,
    ctx: &EvalCtx,
    fixed: &[Value],
    attrs_from: &LinkedMesh<()>,
    key: VertexKey,
  ) -> Result<Value, ErrorStack> {
    let Some(plan) = &self.plan else {
      return ctx.invoke_callable(self.callable, fixed, EMPTY_KWARGS);
    };
    let Callable::Closure(closure) = &**self.callable else {
      unreachable!()
    };
    let mut prefilled: SmallVec<[(usize, Value); 4]> = SmallVec::new();
    for (slot, src) in &plan.bag {
      let v = match src {
        Source::Fixed(i) => fixed[*i].clone(),
        Source::Ix => Value::Int(plan.ix_of.as_ref().unwrap()[&key] as i64),
        Source::Attr(name) => attr_value(&attrs_from.vertex_channels[name], key),
      };
      prefilled.push((*slot, v));
    }
    let res =
      ctx.invoke_closure_prefilled(self.callable, closure, &fixed[..plan.n_fixed], prefilled);
    self.scalar.tick(res)
  }

  /// The callback's value at every vertex in `keys`, in order, each passed through `lanes`;
  /// `fixed(i, j)` is fixed param `i` (of `arities[i]` components) at `keys[j]`. With
  /// `vectorize`, bodies the vectorizer supports run as whole-mesh kernel passes and `lanes` only
  /// sees the first vertex's value.
  #[allow(clippy::too_many_arguments)]
  pub fn eval_all(
    &self,
    ctx: &EvalCtx,
    attrs_from: &LinkedMesh<()>,
    keys: &[VertexKey],
    vectorize: bool,
    arities: &[u8],
    fixed: impl Fn(usize, usize) -> Vec3,
    mut lanes: impl FnMut(Value) -> Result<[f32; 4], ErrorStack>,
    wrap_err: impl Fn(ErrorStack) -> ErrorStack,
  ) -> Result<Vec<[f32; 4]>, ErrorStack> {
    let fast = match vectorize {
      true => self
        .try_vectorized(ctx, attrs_from, keys, arities, &fixed)
        .transpose()?,
      false => None,
    };
    let mut vals = Vec::new();
    if fast.is_none() || ctx.tex_vectorize.verify.get() {
      vals.reserve(keys.len());
      for (j, &k) in keys.iter().enumerate() {
        let args: SmallVec<[Value; 3]> = (0..self.n_fixed)
          .map(|i| fixed_value(arities[i], fixed(i, j)))
          .collect();
        let v = self.invoke(ctx, &args, attrs_from, k).map_err(&wrap_err)?;
        vals.push(lanes(v)?);
      }
    }
    let Some((planes, int)) = fast else {
      return Ok(vals);
    };
    let fast_vals: Vec<[f32; 4]> = (0..keys.len())
      .map(|i| std::array::from_fn(|c| planes.get(c).map_or(0., |p| p[i])))
      .collect();
    lanes(lanes_value(planes.len(), int, fast_vals[0]))?;
    let same = |(a, b): (&f32, &f32)| a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan();
    if !vals.is_empty()
      && !vals
        .iter()
        .flatten()
        .zip(fast_vals.iter().flatten())
        .all(same)
    {
      return Err(ErrorStack::new(
        "VECTORIZE_VERIFY: vectorized per-vertex callback differs from the scalar result",
      ));
    }
    Ok(fast_vals)
  }

  /// `eval_points` at refinement probes as `(pos, normal)`: per-probe lanes, the plane count
  /// and int-ness.
  pub fn eval_probes(
    &self,
    ctx: &EvalCtx,
    m: &LinkedMesh<()>,
    probes: &[(Vec3, Site)],
  ) -> Option<Result<(usize, bool, Vec<[f32; 4]>), ErrorStack>> {
    let pts: Vec<[Vec3; 2]> = probes.iter().map(|(p, s)| [*p, s.normal(m)]).collect();
    let planes = self.eval_points(ctx, pts.len(), &[3, 3], |i, j| pts[j][i])?;
    Some(planes.map(|(planes, int)| {
      let at = |i| std::array::from_fn(|c| planes.get(c).map_or(0., |p: &Rc<Plane>| p[i]));
      (planes.len(), int, (0..pts.len()).map(at).collect())
    }))
  }

  fn try_vectorized(
    &self,
    ctx: &EvalCtx,
    attrs_from: &LinkedMesh<()>,
    keys: &[VertexKey],
    fixed_arities: &[u8],
    fixed: impl Fn(usize, usize) -> Vec3,
  ) -> Option<Result<(Vec<Rc<Plane>>, bool), ErrorStack>> {
    let plan = self.plan.as_ref()?;
    // A bag only follows a full set of fixed params, so `Source::Fixed` never indexes past these.
    let mut arities = fixed_arities[..plan.n_fixed].to_vec();
    let mut chans = Vec::new();
    let mut bag = Vec::with_capacity(plan.bag.len());
    let mut ix = None;
    for (slot, src) in &plan.bag {
      let input = match src {
        Source::Fixed(i) => *i,
        // The vectorizer bounds `ix` by the element count.
        Source::Ix if plan.ix_of.as_ref().unwrap().len() != keys.len() => return None,
        Source::Ix => *ix.get_or_insert_with(|| {
          arities.push(1);
          arities.len() - 1
        }),
        Source::Attr(name) => {
          let ch = &attrs_from.vertex_channels[name];
          arities.push(ch.store.arity() as u8);
          chans.push(ch);
          arities.len() - 1
        }
      };
      bag.push((*slot as u16, input as u8));
    }
    let pack = || {
      let mut planes = Vec::new();
      let mut push = |arity: usize, at: &dyn Fn(usize, VertexKey) -> Option<[f32; 4]>| {
        let mut chs = vec![Vec::with_capacity(keys.len()); arity];
        for (j, &k) in keys.iter().enumerate() {
          let v = at(j, k)?;
          for (c, ch) in chs.iter_mut().enumerate() {
            ch.push(v[c]);
          }
        }
        planes.extend(chs.into_iter().map(|ch| Rc::new(Plane::adopt(ch))));
        Some(())
      };
      for i in 0..plan.n_fixed {
        push(fixed_arities[i] as usize, &|j, _| {
          let v = fixed(i, j);
          Some([v.x, v.y, v.z, 0.])
        })?;
      }
      // Inputs are packed in `arities` order; `ix` and attrs interleave in bag order.
      let (mut chans, ix_of) = (chans.iter(), plan.ix_of.as_ref());
      for input in plan.n_fixed..arities.len() {
        if Some(input) == ix {
          push(1, &|_, k| Some([ix_of.unwrap()[&k] as f32, 0., 0., 0.]))?;
        } else {
          let ch = chans.next().unwrap();
          push(ch.store.arity(), &|_, k| ch.get(k))?;
        }
      }
      Some(planes)
    };
    crate::tex_vectorize::try_vectorized_vertex(
      ctx,
      self.callable,
      &arities,
      plan.n_fixed,
      &bag,
      ix.map(|i| i as u8),
      keys.len(),
      pack,
    )
  }
}

/// A channel slot as a script value; `Nil` where the channel has no entry for `key`.
pub(crate) fn attr_value(ch: &Channel<VertexKey>, key: VertexKey) -> Value {
  match &ch.store {
    ChannelStore::Scalar(m) => m.get(key).map_or(Value::Nil, |&v| Value::Float(v)),
    ChannelStore::Vec2(m) => m
      .get(key)
      .map_or(Value::Nil, |&[a, b]| Value::Vec2(Vector2::new(a, b))),
    ChannelStore::Vec3(m) => m
      .get(key)
      .map_or(Value::Nil, |&[a, b, c]| Value::Vec3(Vec3::new(a, b, c))),
    ChannelStore::Vec4(m) => m
      .get(key)
      .map_or(Value::Nil, |&v| Value::Vec4(Rc::new(Vector4::from(v)))),
  }
}
