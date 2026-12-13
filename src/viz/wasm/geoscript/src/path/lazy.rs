use std::{hash::Hasher, rc::Rc};

use super::{Path, SubpathTopology};
use crate::{
  builtins::trace_path::normalize_guides,
  path_building::eval_cardinal_spline,
  transfer::{Dec, Enc, Res},
  Callable, ErrorStack, EvalCtx, Value, Vec2, EMPTY_KWARGS,
};

pub(crate) trait AbstractPath {
  fn name(&self) -> &'static str;
  fn eval_raw(&self, t: f32, ctx: &EvalCtx) -> Result<Vec2, ErrorStack>;
  fn eval_many_raw(&self, ts: &[f32], ctx: &EvalCtx) -> Result<Vec<Vec2>, ErrorStack> {
    ts.iter().map(|&t| self.eval_raw(t, ctx)).collect()
  }
  /// Local `t`, sorted, within `[0, 1]`; empty when nothing is known.
  fn critical_t_values(&self) -> Vec<f32>;
  /// Known piece boundaries used to seed adaptive materialization, not crease annotations.
  fn sampling_t_values(&self) -> Vec<f32> {
    self.critical_t_values()
  }
  fn is_piecewise_linear(&self) -> bool {
    false
  }
  fn topology(&self) -> Option<SubpathTopology> {
    None
  }
  fn content_hash(&self, _h: &mut dyn Hasher) -> bool {
    false
  }
  /// User callable driving this path, for the optimizer's purity checks.
  fn closure(&self) -> Option<&Rc<Callable>> {
    None
  }
  fn children(&self) -> Vec<&Rc<Path>> {
    Vec::new()
  }
  fn encode(&self, e: &mut Enc) -> Res;
}

pub(crate) fn decode(d: &mut Dec) -> Rc<dyn AbstractPath> {
  match d.tag() {
    0 => Rc::new(ClosurePath {
      f: d.callable(),
      closed: d.opt(|d| d.r.bool()),
    }),
    1 => Rc::new(LerpPath {
      a: d.path(),
      b: d.path(),
      mix: d.r.pod(),
      merged_critical: d.r.vec(),
    }),
    2 => Rc::new(CatmullRom2D {
      points: d.r.vec(),
      tension: d.r.pod(),
      closed: d.r.bool(),
    }),
    3 => Rc::new(Trimmed {
      inner: d.path(),
      start_t: d.r.pod(),
      span: d.r.pod(),
      critical: d.r.vec(),
    }),
    4 => Rc::new(Shifted {
      inner: d.path(),
      shift: d.r.pod(),
    }),
    tag => crate::transfer::bad(tag),
  }
}

pub(crate) struct ClosurePath {
  pub f: Rc<Callable>,
  pub closed: Option<bool>,
}

impl AbstractPath for ClosurePath {
  fn encode(&self, e: &mut Enc) -> Res {
    e.w.pod(0u8);
    e.callable(&self.f)?;
    e.opt(self.closed, |e, closed| {
      e.w.bool(closed);
      Ok(())
    })
  }

  fn name(&self) -> &'static str {
    "path(fn)"
  }

  fn eval_raw(&self, t: f32, ctx: &EvalCtx) -> Result<Vec2, ErrorStack> {
    let val = ctx
      .invoke_callable(&self.f, &[Value::Float(t)], EMPTY_KWARGS)
      .map_err(|e| e.wrap("Error invoking path callable"))?;
    val
      .as_vec2()
      .copied()
      .ok_or_else(|| ErrorStack::new(format!("path callable returned a non-vec2 value: {val:?}")))
  }

  fn critical_t_values(&self) -> Vec<f32> {
    Vec::new()
  }

  fn topology(&self) -> Option<SubpathTopology> {
    self.closed.map(|closed| SubpathTopology { closed })
  }

  fn closure(&self) -> Option<&Rc<Callable>> {
    Some(&self.f)
  }
}

pub(crate) struct LerpPath {
  pub a: Rc<Path>,
  pub b: Rc<Path>,
  pub mix: f32,
  merged_critical: Vec<f32>,
}

impl LerpPath {
  /// Critical points merge the inputs'; with neither known, `sample_count + 1` uniform values.
  pub(crate) fn new(a: Rc<Path>, b: Rc<Path>, mix: f32, sample_count: usize) -> Self {
    let (mut ca, mut cb) = (a.critical_t_values(), b.critical_t_values());
    let merged_critical = if ca.is_empty() && cb.is_empty() {
      let count = sample_count + 1;
      (0..count)
        .map(|i| i as f32 / (count - 1).max(1) as f32)
        .collect()
    } else {
      ca.append(&mut cb);
      normalize_guides(&ca)
    };
    Self {
      a,
      b,
      mix,
      merged_critical,
    }
  }
}

impl AbstractPath for LerpPath {
  fn encode(&self, e: &mut Enc) -> Res {
    e.w.pod(1u8);
    e.path(&self.a)?;
    e.path(&self.b)?;
    e.w.pod(self.mix);
    e.w.slice(&self.merged_critical);
    Ok(())
  }

  fn name(&self) -> &'static str {
    "lerp_paths"
  }

  fn eval_raw(&self, t: f32, ctx: &EvalCtx) -> Result<Vec2, ErrorStack> {
    if self.mix <= 0.0 {
      return self.a.eval_at(t, ctx);
    }
    if self.mix >= 1.0 {
      return self.b.eval_at(t, ctx);
    }
    let a = self.a.eval_at(t, ctx)?;
    let b = self.b.eval_at(t, ctx)?;
    Ok(a + (b - a) * self.mix)
  }

  fn eval_many_raw(&self, ts: &[f32], ctx: &EvalCtx) -> Result<Vec<Vec2>, ErrorStack> {
    if self.mix <= 0.0 {
      return self.a.eval_many(ts, ctx);
    }
    if self.mix >= 1.0 {
      return self.b.eval_many(ts, ctx);
    }
    let mut out = self.a.eval_many(ts, ctx)?;
    for (a, b) in out.iter_mut().zip(self.b.eval_many(ts, ctx)?) {
      *a += (b - *a) * self.mix;
    }
    Ok(out)
  }

  fn critical_t_values(&self) -> Vec<f32> {
    self.merged_critical.clone()
  }

  fn sampling_t_values(&self) -> Vec<f32> {
    if self.mix <= 0. {
      return self.a.sampling_t_values();
    }
    if self.mix >= 1. {
      return self.b.sampling_t_values();
    }
    let mut ts = self.a.sampling_t_values();
    ts.extend(self.b.sampling_t_values());
    // stable sort: driftsort merges the two presorted runs in O(n)
    ts.sort_by(f32::total_cmp);
    ts.dedup();
    ts
  }

  fn is_piecewise_linear(&self) -> bool {
    (self.mix >= 1. || self.a.is_piecewise_linear())
      && (self.mix <= 0. || self.b.is_piecewise_linear())
  }

  fn children(&self) -> Vec<&Rc<Path>> {
    vec![&self.a, &self.b]
  }
}

pub(crate) struct CatmullRom2D {
  pub points: Vec<Vec2>,
  pub tension: f32,
  pub closed: bool,
}

impl AbstractPath for CatmullRom2D {
  fn encode(&self, e: &mut Enc) -> Res {
    e.w.pod(2u8);
    e.w.slice(&self.points);
    e.w.pod(self.tension);
    e.w.bool(self.closed);
    Ok(())
  }

  fn name(&self) -> &'static str {
    "catmull_rom"
  }

  fn eval_raw(&self, t: f32, _ctx: &EvalCtx) -> Result<Vec2, ErrorStack> {
    Ok(eval_cardinal_spline(
      &self.points,
      t,
      self.tension,
      self.closed,
    ))
  }

  fn critical_t_values(&self) -> Vec<f32> {
    vec![0.0, 1.0]
  }

  fn sampling_t_values(&self) -> Vec<f32> {
    let n = if self.closed {
      self.points.len()
    } else {
      self.points.len().saturating_sub(1)
    }
    .max(1);
    (0..=n).map(|i| i as f32 / n as f32).collect()
  }

  fn topology(&self) -> Option<SubpathTopology> {
    Some(SubpathTopology {
      closed: self.closed,
    })
  }

  fn content_hash(&self, h: &mut dyn Hasher) -> bool {
    for p in &self.points {
      h.write_u32(p.x.to_bits());
      h.write_u32(p.y.to_bits());
    }
    h.write_u32(self.tension.to_bits());
    h.write_u8(self.closed as u8);
    true
  }
}

/// `[start_t, start_t + span]` of `inner`, remapped to `[0, 1]`.
pub(crate) struct Trimmed {
  pub inner: Rc<Path>,
  pub start_t: f32,
  pub span: f32,
  critical: Vec<f32>,
}

impl Trimmed {
  pub(crate) fn new(inner: Rc<Path>, start_t: f32, end_t: f32) -> Self {
    let span = end_t - start_t;
    let critical = inner
      .critical_t_values()
      .into_iter()
      .filter(|&t| t >= start_t - 1e-6 && t <= end_t + 1e-6)
      .map(|t| ((t - start_t) / span).clamp(0.0, 1.0))
      .collect();
    Self {
      inner,
      start_t,
      span,
      critical,
    }
  }

  fn inner_t(&self, t: f32) -> f32 {
    (self.start_t + t.clamp(0.0, 1.0) * self.span).clamp(0.0, 1.0)
  }
}

impl AbstractPath for Trimmed {
  fn encode(&self, e: &mut Enc) -> Res {
    e.w.pod(3u8);
    e.path(&self.inner)?;
    e.w.pod(self.start_t);
    e.w.pod(self.span);
    e.w.slice(&self.critical);
    Ok(())
  }

  fn name(&self) -> &'static str {
    "trim_path"
  }

  fn eval_raw(&self, t: f32, ctx: &EvalCtx) -> Result<Vec2, ErrorStack> {
    self.inner.eval_at(self.inner_t(t), ctx)
  }

  fn eval_many_raw(&self, ts: &[f32], ctx: &EvalCtx) -> Result<Vec<Vec2>, ErrorStack> {
    let ts: Vec<f32> = ts.iter().map(|&t| self.inner_t(t)).collect();
    self.inner.eval_many(&ts, ctx)
  }

  fn critical_t_values(&self) -> Vec<f32> {
    self.critical.clone()
  }

  fn sampling_t_values(&self) -> Vec<f32> {
    self
      .inner
      .sampling_t_values()
      .into_iter()
      .filter(|&t| t >= self.start_t && t <= self.start_t + self.span)
      .map(|t| ((t - self.start_t) / self.span).clamp(0., 1.))
      .collect()
  }

  fn is_piecewise_linear(&self) -> bool {
    self.inner.is_piecewise_linear()
  }

  fn children(&self) -> Vec<&Rc<Path>> {
    vec![&self.inner]
  }
}

/// Closed `inner` restarted at `shift`: `t ↦ inner(fract(t + shift))`.
pub(crate) struct Shifted {
  pub inner: Rc<Path>,
  pub shift: f32,
}

impl Shifted {
  fn inner_t(&self, t: f32) -> f32 {
    (t.clamp(0., 1.) + self.shift).rem_euclid(1.)
  }

  /// Inner boundaries in shifted `t`; one on the seam reads as both `0` and `1`.
  fn remap(&self, ts: Vec<f32>, seam: bool) -> Vec<f32> {
    let mut out: Vec<f32> = ts
      .into_iter()
      .map(|t| (t - self.shift).rem_euclid(1.))
      .filter(|&t| t > 1e-6 && t < 1. - 1e-6)
      .collect();
    out.sort_by(f32::total_cmp);
    out.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    if seam {
      out.insert(0, 0.);
      out.push(1.);
    }
    out
  }
}

impl AbstractPath for Shifted {
  fn encode(&self, e: &mut Enc) -> Res {
    e.w.pod(4u8);
    e.path(&self.inner)?;
    e.w.pod(self.shift);
    Ok(())
  }

  fn name(&self) -> &'static str {
    "align_start"
  }

  fn eval_raw(&self, t: f32, ctx: &EvalCtx) -> Result<Vec2, ErrorStack> {
    self.inner.eval_at(self.inner_t(t), ctx)
  }

  fn eval_many_raw(&self, ts: &[f32], ctx: &EvalCtx) -> Result<Vec<Vec2>, ErrorStack> {
    let ts: Vec<f32> = ts.iter().map(|&t| self.inner_t(t)).collect();
    self.inner.eval_many(&ts, ctx)
  }

  fn critical_t_values(&self) -> Vec<f32> {
    let ts = self.inner.critical_t_values();
    let seam = ts
      .iter()
      .any(|&t| ((t - self.shift).rem_euclid(1.) - 0.5).abs() > 0.5 - 1e-6);
    self.remap(ts, seam)
  }

  fn sampling_t_values(&self) -> Vec<f32> {
    self.remap(self.inner.sampling_t_values(), true)
  }

  fn is_piecewise_linear(&self) -> bool {
    self.inner.is_piecewise_linear()
  }

  fn topology(&self) -> Option<SubpathTopology> {
    Some(SubpathTopology { closed: true })
  }

  fn children(&self) -> Vec<&Rc<Path>> {
    vec![&self.inner]
  }
}
