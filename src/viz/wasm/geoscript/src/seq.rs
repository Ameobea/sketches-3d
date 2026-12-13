use crate::ValueMap;
use std::{
  cell::{RefCell, UnsafeCell},
  collections::VecDeque,
  fmt::Debug,
  iter::Enumerate,
  rc::Rc,
};

use mesh::{linked_mesh::Vec3, LinkedMesh};
use nalgebra::{Matrix3, Matrix4};
use point_distribute::MeshSurfaceSampler;

use crate::{Callable, ErrorStack, EvalCtx, MeshHandle, Sequence, Value, EMPTY_KWARGS};

#[derive(Clone, Debug)]
pub(crate) struct IntRange {
  pub start: i64,
  pub end: Option<i64>,
}

pub(crate) struct IntRangeIter {
  current: i64,
  end: i64,
}

impl Iterator for IntRangeIter {
  type Item = Result<Value, ErrorStack>;

  fn next(&mut self) -> Option<Self::Item> {
    if self.current < self.end {
      let value = Value::Int(self.current);
      self.current += 1;
      Some(Ok(value))
    } else {
      None
    }
  }
}

impl IntoIterator for IntRange {
  type Item = Result<Value, ErrorStack>;
  type IntoIter = IntRangeIter;

  fn into_iter(self) -> Self::IntoIter {
    IntRangeIter {
      current: self.start,
      end: self.end.unwrap_or(i64::MAX),
    }
  }
}

impl Sequence for IntRange {
  fn encode(&self, e: &mut crate::transfer::Enc) -> crate::transfer::Res {
    e.w.pod(1u8);
    e.w.pod(self.start);
    e.opt(self.end, |e, end| {
      e.w.pod(end);
      Ok(())
    })
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(Vec::new())
  }

  fn exact_len(&self) -> Option<usize> {
    self.end.map(|end| (end - self.start).max(0) as usize)
  }

  fn consume(&self, _ctx: &EvalCtx) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>>> {
    Box::new(self.clone().into_iter())
  }
}

#[derive(Debug)]
pub(crate) struct MapSeq {
  pub inner: Rc<dyn Sequence>,
  pub cb: Rc<Callable>,
}

impl Sequence for MapSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![
      Value::Callable(Rc::clone(&self.cb)),
      Value::Sequence(Rc::clone(&self.inner)),
    ])
  }

  fn exact_len(&self) -> Option<usize> {
    self.inner.exact_len()
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    let inner = self.inner.consume(ctx).enumerate();
    let cb = Rc::clone(&self.cb);
    Box::new(inner.map(move |(i, res)| {
      match res {
        Ok(v) => ctx
          .invoke_callable_owned(&cb, &mut [v, Value::Int(i as i64)], EMPTY_KWARGS)
          .map_err(|err| err.wrap("cb passed to map produced an error")),
        Err(err) => Err(err),
      }
    }))
  }
}

#[derive(Debug)]
pub(crate) struct FilterSeq {
  pub inner: Rc<dyn Sequence>,
  pub cb: Rc<Callable>,
}

impl Sequence for FilterSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![
      Value::Callable(Rc::clone(&self.cb)),
      Value::Sequence(Rc::clone(&self.inner)),
    ])
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    let inner = self.inner.consume(ctx);
    let cb = Rc::clone(&self.cb);

    Box::new(inner.enumerate().filter_map(move |(i, res)| match res {
      Ok(v) => {
        let flag = match ctx.invoke_callable(&cb, &[v.clone(), Value::Int(i as i64)], EMPTY_KWARGS)
        {
          Ok(flag) => flag,
          Err(err) => return Some(Err(err.wrap("cb passed to filter produced an error"))),
        };
        let Some(flag) = flag.as_bool() else {
          return Some(Err(ErrorStack::new(format!(
            "cb passed to filter produced non-bool value: {flag:?}"
          ))));
        };
        if flag {
          Some(Ok(v))
        } else {
          None
        }
      }
      Err(e) => Some(Err(e)),
    }))
  }
}

#[derive(Debug)]
pub(crate) struct ScanSeq {
  pub acc: Value,
  pub inner: Rc<dyn Sequence>,
  pub cb: Rc<Callable>,
}

pub(crate) struct ScanIter<'a> {
  acc: Value,
  inner: Enumerate<Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a>>,
  cb: Rc<Callable>,
  ctx: &'a EvalCtx,
}

impl<'a> Iterator for ScanIter<'a> {
  type Item = Result<Value, ErrorStack>;

  fn next(&mut self) -> Option<Self::Item> {
    if let Some(res) = self.inner.next() {
      match res {
        (ix, Ok(v)) => {
          let args = &mut [self.acc.clone(), v, Value::Int(ix as i64)];
          match self.ctx.invoke_callable_owned(&self.cb, args, EMPTY_KWARGS) {
            Ok(new_acc) => {
              self.acc = new_acc;
              Some(Ok(self.acc.clone()))
            }
            Err(err) => Some(Err(err.wrap("cb passed to scan produced an error"))),
          }
        }
        (_ix, Err(e)) => Some(Err(e)),
      }
    } else {
      None
    }
  }
}

impl Sequence for ScanSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![
      Value::Callable(Rc::clone(&self.cb)),
      Value::Sequence(Rc::clone(&self.inner)),
    ])
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    Box::new(ScanIter {
      acc: self.acc.clone(),
      inner: self.inner.consume(ctx).enumerate(),
      cb: Rc::clone(&self.cb),
      ctx,
    })
  }
}

#[derive(Debug)]
pub(crate) struct FlattenSeq {
  pub inner: Rc<dyn Sequence>,
}

pub(crate) struct FlattenIter<'a> {
  inner: Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a>,
  cur_sub_iter: Option<Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a>>,
  ctx: &'a EvalCtx,
}

impl<'a> Iterator for FlattenIter<'a> {
  type Item = Result<Value, ErrorStack>;

  fn next(&mut self) -> Option<Self::Item> {
    if let Some(sub_iter) = &mut self.cur_sub_iter {
      if let Some(res) = sub_iter.next() {
        return Some(res);
      } else {
        self.cur_sub_iter = None;
      }
    }

    match self.inner.next() {
      Some(Ok(Value::Sequence(seq))) => {
        self.cur_sub_iter = Some(seq.consume(self.ctx));
        self.next()
      }
      Some(Ok(other)) => Some(Ok(other)),
      Some(Err(err)) => Some(Err(err.wrap("error produced by inner sequence in flatten"))),
      None => None,
    }
  }
}

impl Sequence for FlattenSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![Value::Sequence(Rc::clone(&self.inner))])
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    Box::new(FlattenIter {
      inner: self.inner.consume(ctx),
      cur_sub_iter: None,
      ctx,
    })
  }
}

/// Append-only storage shared between array values: a view sees the first `len` elements of
/// its store.  Appending to the view that ends at the store's tip writes into spare capacity
/// in place, which makes accumulating with `[*acc, x]` amortized O(1); any other append
/// copies.  Elements below a view's `len` are never moved or mutated while the store is
/// shared, so slices handed out by `Deref` stay valid across appends through other views.
pub(crate) struct SeqBuf {
  store: Rc<UnsafeCell<Vec<Value>>>,
  len: usize,
}

impl SeqBuf {
  #[cfg(test)]
  pub fn with_capacity(cap: usize) -> Self {
    Vec::with_capacity(cap).into()
  }

  pub fn store_addr(&self) -> usize {
    Rc::as_ptr(&self.store) as usize
  }

  pub fn capacity(&self) -> usize {
    unsafe { (*self.store.get()).capacity() }
  }

  /// False only if `val` provably holds no view of `store`; appending such a view in place
  /// would form an `Rc` cycle and leak the store.
  fn may_hold(val: &Value, store: &Rc<UnsafeCell<Vec<Value>>>, budget: &mut u32) -> bool {
    if *budget == 0 {
      return true;
    }
    *budget -= 1;
    match val {
      Value::Sequence(seq) => match crate::seq_as_eager(&**seq) {
        Some(eager) => {
          Rc::ptr_eq(&eager.inner.store, store)
            || eager.inner.iter().any(|v| Self::may_hold(v, store, budget))
        }
        None => true,
      },
      Value::Map(map) => map.values().any(|v| Self::may_hold(v, store, budget)),
      Value::Callable(_) | Value::Path(_) => true,
      _ => false,
    }
  }

  pub fn push(&mut self, val: Value) {
    if let Some(store) = Rc::get_mut(&mut self.store) {
      let vec = store.get_mut();
      vec.truncate(self.len);
      vec.push(val);
      self.len += 1;
      return;
    }

    // SAFETY: single-threaded, and no `&Vec` outlives a `SeqBuf` method call.  Pushing within
    // capacity never reallocates, and the slot written is past every live view's `len`.
    let vec = unsafe { &mut *self.store.get() };
    if vec.len() == self.len
      && vec.len() < vec.capacity()
      && !Self::may_hold(&val, &self.store, &mut 64)
    {
      vec.push(val);
      self.len += 1;
      return;
    }

    let mut grown = Vec::with_capacity(((self.len + 1) * 2).max(4));
    grown.extend_from_slice(self);
    grown.push(val);
    *self = grown.into();
  }
}

impl From<Vec<Value>> for SeqBuf {
  fn from(vec: Vec<Value>) -> Self {
    Self {
      len: vec.len(),
      store: Rc::new(UnsafeCell::new(vec)),
    }
  }
}

impl Clone for SeqBuf {
  fn clone(&self) -> Self {
    Self {
      store: Rc::clone(&self.store),
      len: self.len,
    }
  }
}

impl std::ops::Deref for SeqBuf {
  type Target = [Value];

  fn deref(&self) -> &[Value] {
    unsafe { std::slice::from_raw_parts((*self.store.get()).as_ptr(), self.len) }
  }
}

impl Debug for SeqBuf {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    (**self).fmt(f)
  }
}

#[derive(Clone)]
pub(crate) struct EagerSeq {
  pub inner: SeqBuf,
  /// The element hint these values last passed; they never change, so it still holds.
  pub fits: RefCell<Option<crate::ty::TypeHint>>,
  /// Whether any element is or holds a callable — fixed for this immutable view, and what lets
  /// the fold's effect search pass over plain data without walking it every run.
  pub holds_callable: std::cell::OnceCell<bool>,
}

impl Debug for EagerSeq {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("EagerSeq")
      .field("inner", &self.inner)
      .field("fits", &self.fits)
      .finish()
  }
}

impl EagerSeq {
  pub fn new(vec: Vec<Value>) -> Self {
    Self::from_buf(vec.into())
  }

  pub fn from_buf(inner: SeqBuf) -> Self {
    Self {
      inner,
      fits: RefCell::default(),
      holds_callable: Default::default(),
    }
  }
}

impl Sequence for EagerSeq {
  fn encode(&self, e: &mut crate::transfer::Enc) -> crate::transfer::Res {
    e.w.pod(0u8);
    e.list(self.inner.iter(), crate::transfer::Enc::value)
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(Vec::new())
  }

  fn exact_len(&self) -> Option<usize> {
    Some(self.inner.len())
  }

  fn consume<'a>(
    &self,
    _ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    // clone elements lazily so short-circuiting consumers don't pay for the whole vec
    let inner = self.inner.clone();
    Box::new((0..inner.len()).map(move |i| Ok(inner[i].clone())))
  }
}

#[derive(Debug)]
pub(crate) struct PointDistributeSeq {
  pub mesh: MeshHandle,
  pub seed: u64,
  pub point_count: Option<usize>,
  pub cb: Option<Rc<Callable>>,
  pub world_space: bool,
}

impl Clone for PointDistributeSeq {
  fn clone(&self) -> Self {
    Self {
      mesh: self.mesh.clone(false, false, false),
      seed: self.seed,
      point_count: self.point_count,
      cb: self.cb.clone(),
      world_space: self.world_space,
    }
  }
}

pub(crate) struct PointDistributeIter<'a> {
  ctx: &'a EvalCtx,
  mesh: MeshHandle,
  normal_mat: Matrix3<f32>,
  sampler: MeshSurfaceSampler<'static>,
  cb: Option<Rc<Callable>>,
  world_space: bool,
}

impl<'a> PointDistributeIter<'a> {
  pub fn new(
    ctx: &'a EvalCtx,
    mesh: MeshHandle,
    seed: u64,
    cb: Option<Rc<Callable>>,
    world_space: bool,
  ) -> Result<Self, ErrorStack> {
    // safe because this reference will only live as long as the iterator, and by holding the `Arc`
    // internally, we can ensure that it's not dropped while the iterator is still in use.
    let static_mesh: &'static LinkedMesh<()> =
      unsafe { std::mem::transmute::<&LinkedMesh<()>, &'static LinkedMesh<()>>(&mesh.mesh) };

    let sampler = MeshSurfaceSampler::new(static_mesh, Some(seed)).map_err(|err| {
      ErrorStack::wrap(
        ErrorStack::new(err),
        "Error creating point distribute sampler",
      )
    })?;

    let linear = mesh.transform.fixed_view::<3, 3>(0, 0).into_owned();
    Ok(Self {
      ctx,
      normal_mat: linear.try_inverse().map_or(linear, |inv| inv.transpose()),
      mesh,
      sampler,
      cb,
      world_space,
    })
  }
}

impl<'a> Iterator for PointDistributeIter<'a> {
  type Item = Result<Value, ErrorStack>;

  fn next(&mut self) -> Option<Self::Item> {
    match self.sampler.sample() {
      (pos, mut normal) => {
        let mut pos = Vec3::new(pos.x, pos.y, pos.z);
        if self.world_space {
          pos = (self.mesh.transform * pos.push(1.)).xyz();
          normal = (self.normal_mat * normal)
            .try_normalize(1e-12)
            .unwrap_or(normal);
        }
        let value = Value::Vec3(Vec3::new(pos.x, pos.y, pos.z));
        if let Some(cb) = &self.cb {
          let mapped = self
            .ctx
            .invoke_callable(cb, &[value, Value::Vec3(normal)], EMPTY_KWARGS);
          Some(mapped)
        } else {
          Some(Ok(value))
        }
      }
    }
  }
}

impl Sequence for PointDistributeSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    // sampling uses a self-seeded sampler, not ctx rng
    Some(
      self
        .cb
        .iter()
        .map(|cb| Value::Callable(Rc::clone(cb)))
        .collect(),
    )
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    let mesh = self.mesh.clone(false, false, false);
    let iter =
      match PointDistributeIter::new(ctx, mesh, self.seed, self.cb.clone(), self.world_space) {
        Ok(iter) => iter,
        Err(err) => {
          return Box::new(std::iter::once(Err(
            err.wrap("Error creating point distribute iterator"),
          )))
        }
      };

    if let Some(point_count) = self.point_count {
      Box::new(iter.take(point_count))
    } else {
      Box::new(iter)
    }
  }
}

/// Wrapper over an inner `Iterator` that produces `Value` items
#[derive(Clone)]
pub(crate) struct IteratorSeq<T: Iterator<Item = Result<Value, ErrorStack>> + Clone + 'static> {
  pub inner: T,
}

impl<T: Iterator<Item = Result<Value, ErrorStack>> + Clone> Debug for IteratorSeq<T> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "IteratorSeq {{ ... }}")
  }
}

impl<T: Iterator<Item = Result<Value, ErrorStack>> + Clone + 'static> Sequence for IteratorSeq<T> {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  // only builtins construct these, over plain data
  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(Vec::new())
  }

  fn consume<'a>(
    &self,
    _ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    Box::new(self.inner.clone())
  }
}

#[derive(Debug)]
pub(crate) struct MeshVertsSeq<const WORLD_SPACE: bool> {
  pub mesh: MeshHandle,
}

impl<const WORLD_SPACE: bool> Clone for MeshVertsSeq<WORLD_SPACE> {
  fn clone(&self) -> Self {
    Self {
      mesh: self.mesh.clone(false, false, false),
    }
  }
}

pub(crate) struct MeshVertsIter<const WORLD_SPACE: bool> {
  #[allow(dead_code)]
  mesh: MeshHandle,
  iter: Box<dyn Iterator<Item = Result<Value, ErrorStack>>>,
}

impl<const WORLD_SPACE: bool> MeshVertsIter<WORLD_SPACE> {
  pub fn new(mesh: MeshHandle) -> Self {
    // safe because this reference will only live as long as the iterator, and by holding the `Arc`
    // internally, we can ensure that it's not dropped while the iterator is still in use.
    let static_mesh: &'static LinkedMesh<()> =
      unsafe { std::mem::transmute::<&LinkedMesh<()>, &'static LinkedMesh<()>>(&*mesh.mesh) };

    let iter: impl Iterator<Item = _> + 'static = static_mesh.vertices.values().map(move |vtx| {
      let mut pos = vtx.position;
      if WORLD_SPACE {
        pos = (mesh.transform * pos.push(1.)).xyz();
      }
      Ok(Value::Vec3(pos))
    });

    Self {
      mesh,
      iter: Box::new(iter),
    }
  }
}

impl<const WORLD_SPACE: bool> Iterator for MeshVertsIter<WORLD_SPACE> {
  type Item = Result<Value, ErrorStack>;

  fn next(&mut self) -> Option<Self::Item> {
    self.iter.next()
  }
}

impl<const WORLD_SPACE: bool> Sequence for MeshVertsSeq<WORLD_SPACE> {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(Vec::new())
  }

  fn consume<'a>(
    &self,
    _ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    Box::new(MeshVertsIter::<WORLD_SPACE>::new(
      self.mesh.clone(false, false, false),
    ))
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, std::marker::ConstParamTy)]
pub(crate) enum MapIterMode {
  Keys,
  Values,
  Entries,
}

#[derive(Debug)]
pub(crate) struct MapIterSeq<const MODE: MapIterMode> {
  pub map: Rc<ValueMap>,
}

pub(crate) struct MapIter<const MODE: MapIterMode> {
  iter: crate::value_map::Iter<'static>,
  #[allow(dead_code)]
  map: Rc<ValueMap>,
}

impl<const MODE: MapIterMode> MapIter<MODE> {
  pub fn new(map: Rc<ValueMap>) -> Self {
    // safe because the held `Rc` keeps the map alive for the life of the iterator, the map
    // is never mutated once shared, and its heap allocation is address-stable
    let iter = unsafe {
      std::mem::transmute::<crate::value_map::Iter<'_>, crate::value_map::Iter<'static>>(map.iter())
    };
    Self { iter, map }
  }
}

impl<const MODE: MapIterMode> Iterator for MapIter<MODE> {
  type Item = Result<Value, ErrorStack>;

  fn next(&mut self) -> Option<Self::Item> {
    let (key, val) = self.iter.next()?;
    Some(Ok(match MODE {
      MapIterMode::Keys => Value::String(key.clone()),
      MapIterMode::Values => val.clone(),
      MapIterMode::Entries => Value::Sequence(Rc::new(EagerSeq::new(vec![
        Value::String(key.clone()),
        val.clone(),
      ]))),
    }))
  }

  fn size_hint(&self) -> (usize, Option<usize>) {
    self.iter.size_hint()
  }
}

impl<const MODE: MapIterMode> Sequence for MapIterSeq<MODE> {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(Vec::new())
  }

  fn consume<'a>(
    &self,
    _ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    Box::new(MapIter::<MODE>::new(Rc::clone(&self.map)))
  }
}

pub(crate) struct TakeSeq {
  pub inner: Rc<dyn Sequence>,
  pub count: usize,
}

impl Sequence for TakeSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![Value::Sequence(Rc::clone(&self.inner))])
  }

  fn exact_len(&self) -> Option<usize> {
    self.inner.exact_len().map(|n| n.min(self.count))
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    let inner = self.inner.consume(ctx);
    Box::new(inner.take(self.count))
  }
}

impl Debug for TakeSeq {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "TakeSeq {{ count: {}, inner: {:?} }}",
      self.count, self.inner
    )
  }
}

pub(crate) struct SkipSeq {
  pub inner: Rc<dyn Sequence>,
  pub count: usize,
}

impl Sequence for SkipSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![Value::Sequence(Rc::clone(&self.inner))])
  }

  fn exact_len(&self) -> Option<usize> {
    self.inner.exact_len().map(|n| n.saturating_sub(self.count))
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    let inner = self.inner.consume(ctx);
    Box::new(inner.skip(self.count))
  }
}

impl Debug for SkipSeq {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "SkipSeq {{ count: {}, inner: {:?} }}",
      self.count, self.inner
    )
  }
}

pub(crate) struct TakeWhileSeq {
  pub inner: Rc<dyn Sequence>,
  pub cb: Rc<Callable>,
}

pub(crate) struct TakeWhileIter<'a> {
  inner: Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a>,
  cb: Rc<Callable>,
  ctx: &'a EvalCtx,
}

impl Iterator for TakeWhileIter<'_> {
  type Item = Result<Value, ErrorStack>;

  fn next(&mut self) -> Option<Self::Item> {
    let res = self.inner.next()?;
    let Ok(val) = res else {
      return Some(res);
    };

    match self
      .ctx
      .invoke_callable(&self.cb, &[val.clone()], EMPTY_KWARGS)
    {
      Ok(Value::Bool(flag)) => {
        if flag {
          Some(Ok(val))
        } else {
          None
        }
      }
      Ok(other) => Some(Err(ErrorStack::new(format!(
        "cb passed to `take_while` produced value which could not be interpreted as a bool; \
         found: {other:?}"
      )))),
      Err(err) => Some(Err(err.wrap("cb passed to `take_while` produced an error"))),
    }
  }
}

impl Sequence for TakeWhileSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![
      Value::Callable(Rc::clone(&self.cb)),
      Value::Sequence(Rc::clone(&self.inner)),
    ])
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    Box::new(TakeWhileIter {
      inner: self.inner.consume(ctx),
      cb: Rc::clone(&self.cb),
      ctx,
    })
  }
}

impl Debug for TakeWhileSeq {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "TakeWhileSeq {{ inner: {:?}, cb: {:?} }}",
      self.inner, self.cb
    )
  }
}

#[derive(Debug)]
pub(crate) struct SkipWhileSeq {
  pub inner: Rc<dyn Sequence>,
  pub cb: Rc<Callable>,
}

pub(crate) struct SkipWhileIter<'a> {
  inner: Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a>,
  cb: Rc<Callable>,
  ctx: &'a EvalCtx,
  skipping: bool,
}

impl Iterator for SkipWhileIter<'_> {
  type Item = Result<Value, ErrorStack>;

  fn next(&mut self) -> Option<Self::Item> {
    if !self.skipping {
      return self.inner.next();
    }
    for res in self.inner.by_ref() {
      let Ok(val) = res else {
        return Some(res);
      };

      match self
        .ctx
        .invoke_callable(&self.cb, &[val.clone()], EMPTY_KWARGS)
      {
        Ok(Value::Bool(flag)) => {
          if flag {
            continue;
          } else {
            self.skipping = false;
            return Some(Ok(val));
          }
        }
        Ok(other) => {
          return Some(Err(ErrorStack::new(format!(
            "cb passed to `skip_while` produced value which could not be interpreted as a bool; \
             found: {other:?}"
          ))));
        }
        Err(err) => return Some(Err(err.wrap("cb passed to `skip_while` produced an error"))),
      }
    }
    None
  }
}

impl Sequence for SkipWhileSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![
      Value::Callable(Rc::clone(&self.cb)),
      Value::Sequence(Rc::clone(&self.inner)),
    ])
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    Box::new(SkipWhileIter {
      inner: self.inner.consume(ctx),
      cb: Rc::clone(&self.cb),
      ctx,
      skipping: true,
    })
  }
}

#[derive(Debug)]
pub(crate) struct ChainSeq {
  pub inner: VecDeque<Rc<dyn Sequence>>,
}

/// Builds an array literal's value.  Non-splat elements and eager splats accumulate into
/// materialized runs; a lazy splat is chained as-is without being consumed, so the result is
/// an `EagerSeq` unless a lazy seq was splatted, in which case it's a `ChainSeq` of the runs
/// and lazy segments.
pub(crate) struct ArrayLitBuilder {
  /// Set when the literal leads with an eager splat: its store is shared so the elements that
  /// follow can append in place.
  base: Option<SeqBuf>,
  run: Vec<Value>,
  segments: Vec<Rc<dyn Sequence>>,
}

impl ArrayLitBuilder {
  pub fn with_capacity(cap: usize) -> Self {
    Self {
      base: None,
      run: Vec::with_capacity(cap),
      segments: Vec::new(),
    }
  }

  pub fn push(&mut self, val: Value) {
    match &mut self.base {
      Some(base) => base.push(val),
      None => self.run.push(val),
    }
  }

  pub fn push_splat(&mut self, val: Value) -> Result<(), ErrorStack> {
    let Value::Sequence(seq) = val else {
      return Err(ErrorStack::new(format!(
        "Tried to splat value of type {:?} into array; expected a sequence.",
        val.get_type()
      )));
    };
    match crate::seq_as_eager(&*seq) {
      Some(eager) => match &mut self.base {
        Some(base) => eager.inner.iter().for_each(|v| base.push(v.clone())),
        None if self.run.is_empty() => self.base = Some(eager.inner.clone()),
        None => self.run.extend(eager.inner.iter().cloned()),
      },
      None => {
        self.flush_run();
        self.segments.push(seq);
      }
    }
    Ok(())
  }

  fn take_run(&mut self) -> SeqBuf {
    self
      .base
      .take()
      .unwrap_or_else(|| std::mem::take(&mut self.run).into())
  }

  fn flush_run(&mut self) {
    let run = self.take_run();
    if !run.is_empty() {
      self.segments.push(Rc::new(EagerSeq::from_buf(run)));
    }
  }

  pub fn finish(mut self) -> Value {
    if self.segments.is_empty() {
      return Value::Sequence(Rc::new(EagerSeq::from_buf(self.take_run())));
    }
    self.flush_run();
    if self.segments.len() == 1 {
      return Value::Sequence(self.segments.pop().unwrap());
    }
    Value::Sequence(Rc::new(ChainSeq {
      inner: self.segments.into(),
    }))
  }
}

impl ChainSeq {
  pub(crate) fn new(ctx: &EvalCtx, seqs: Rc<dyn Sequence>) -> Result<Self, ErrorStack> {
    let seqs = seqs
      .consume(ctx)
      .map(|res| match res {
        Ok(Value::Sequence(seq)) => Ok(seq),
        Ok(other) => Err(ErrorStack::new(format!(
          "got non-seq value in seq passed to `chain`: {other:?}"
        ))),
        Err(err) => Err(err.wrap("error produced by seq of seqs passed to `chain`")),
      })
      .collect::<Result<VecDeque<_>, _>>()?;
    Ok(Self { inner: seqs })
  }
}

pub(crate) struct ChainIter<'a> {
  ctx: &'a EvalCtx,
  inner: VecDeque<Rc<dyn Sequence>>,
  cur: Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a>,
}

impl<'a> ChainIter<'a> {
  pub fn new(
    ctx: &'a EvalCtx,
    mut inner: VecDeque<Rc<dyn Sequence>>,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    match inner.pop_front() {
      Some(seq) => {
        let iter = seq.consume(ctx);
        Box::new(ChainIter {
          ctx,
          inner,
          cur: iter,
        })
      }
      None => Box::new(std::iter::empty()),
    }
  }
}

impl<'a> Iterator for ChainIter<'a> {
  type Item = Result<Value, ErrorStack>;

  fn next(&mut self) -> Option<Self::Item> {
    loop {
      match self.cur.next() {
        Some(res) => return Some(res),
        None => {
          if let Some(next_seq) = self.inner.pop_front() {
            self.cur = next_seq.consume(self.ctx);
          } else {
            return None;
          }
        }
      }
    }
  }
}

impl Sequence for ChainSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(
      self
        .inner
        .iter()
        .map(|s| Value::Sequence(Rc::clone(s)))
        .collect(),
    )
  }

  fn exact_len(&self) -> Option<usize> {
    self.inner.iter().map(|s| s.exact_len()).sum()
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    Box::new(ChainIter::new(ctx, self.inner.clone()))
  }
}

#[derive(Debug)]
pub(crate) struct ApplyTransformsSeq {
  pub inner: Rc<dyn Sequence>,
}

impl Sequence for ApplyTransformsSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![Value::Sequence(Rc::clone(&self.inner))])
  }

  fn exact_len(&self) -> Option<usize> {
    self.inner.exact_len()
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    let inner = self.inner.consume(ctx);
    Box::new(inner.map(|res| {
      let val = res?;
      let Value::Mesh(mesh) = &val else {
        return Err(ErrorStack::new(format!(
          "apply_transforms: expected Mesh in sequence, got {val:?}"
        )));
      };
      if mesh.transform == Matrix4::identity() {
        return Ok(val);
      }
      let mut val = val;
      let mut shell = crate::MeshShell::of(val.as_mesh().unwrap());
      let mut new_mesh = crate::take_mesh_data(
        &crate::ArgRef::Positional(0),
        std::slice::from_mut(&mut val),
        crate::EMPTY_KWARGS,
      );
      new_mesh.bake_transform(shell.transform);
      shell.transform = Matrix4::identity();
      Ok(shell.wrap(new_mesh))
    }))
  }
}
