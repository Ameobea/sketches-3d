//! Index-keyed arenas backing `LinkedMesh`.
//!
//! Keys are bare `u32` slot indices.  A key that outlives its element reads as absent until the
//! slot is reused and then aliases the new occupant; checked builds (debug, or the `checked_keys`
//! feature) carry a generation alongside each key and panic on that aliasing instead.

use std::{
  fmt::Debug,
  hash::Hash,
  iter::Enumerate,
  marker::PhantomData,
  ops::{Index, IndexMut},
};

pub use generation::Gen;
use generation::SideGens;

/// Per-slot version, bumped on every removal.  Materialized lazily: slots past the end are on
/// version 1.
#[derive(Clone, Default)]
struct Versions(Vec<u32>);

impl Versions {
  #[inline]
  fn get(&self, ix: usize) -> u32 {
    self.0.get(ix).copied().unwrap_or(1)
  }

  fn set(&mut self, ix: usize, version: u32) {
    if self.0.len() <= ix {
      self.0.resize(ix + 1, 1);
    }
    self.0[ix] = version;
  }

  fn bump(&mut self, ix: usize) {
    self.set(ix, self.get(ix) + 1);
  }

  fn bump_all(&mut self, slot_count: usize) {
    if self.0.len() < slot_count {
      self.0.resize(slot_count, 1);
    }
    self.0.iter_mut().for_each(|v| *v += 1);
  }
}

#[cfg(any(debug_assertions, feature = "checked_keys"))]
mod generation {
  #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
  pub struct Gen(u32);

  impl Gen {
    pub const FIRST: Gen = Gen(1);
    pub const CHECKED: bool = true;

    pub fn of(version: u32) -> Gen {
      Gen(version)
    }

    pub fn raw(self) -> u32 {
      self.0
    }
  }

  #[derive(Clone, Default)]
  pub(super) struct SideGens(super::Versions);

  impl SideGens {
    pub fn get(&self, ix: usize) -> Gen {
      Gen(self.0.get(ix))
    }

    pub fn set(&mut self, ix: usize, gen: Gen) {
      self.0.set(ix, gen.0);
    }

    pub fn versions(&self) -> Option<&super::Versions> {
      Some(&self.0)
    }
  }
}

#[cfg(not(any(debug_assertions, feature = "checked_keys")))]
mod generation {
  #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
  pub struct Gen;

  impl Gen {
    pub const FIRST: Gen = Gen;
    pub const CHECKED: bool = false;

    #[inline(always)]
    pub fn of(_version: u32) -> Gen {
      Gen
    }

    #[inline(always)]
    pub fn raw(self) -> u32 {
      1
    }
  }

  #[derive(Clone, Default)]
  pub(super) struct SideGens;

  impl SideGens {
    #[inline(always)]
    pub fn get(&self, _ix: usize) -> Gen {
      Gen
    }

    #[inline(always)]
    pub fn set(&mut self, _ix: usize, _gen: Gen) {}

    #[inline(always)]
    pub fn versions(&self) -> Option<&super::Versions> {
      None
    }
  }
}

pub trait Key: Copy + Eq + Ord + Hash + Debug + Default {
  fn new(ix: u32, gen: Gen) -> Self;
  fn ix(self) -> u32;
  fn gen(self) -> Gen;

  /// The key of slot `ix` in an arena that has never had anything removed from it.
  #[inline(always)]
  fn dense(ix: u32) -> Self {
    Self::new(ix, Gen::FIRST)
  }

  #[inline(always)]
  fn null() -> Self {
    Self::new(u32::MAX, Gen::FIRST)
  }

  #[inline(always)]
  fn is_null(&self) -> bool {
    self.ix() == u32::MAX
  }
}

#[macro_export]
macro_rules! arena_key {
  ($($(#[$meta:meta])* $vis:vis struct $name:ident;)*) => {
    $(
      $(#[$meta])*
      #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
      $vis struct $name {
        ix: u32,
        gen: $crate::arena::Gen,
      }

      impl $name {
        /// The key of slot `ix` in an arena that has never had anything removed from it.
        #[inline(always)]
        pub const fn dense(ix: u32) -> Self {
          $name { ix, gen: $crate::arena::Gen::FIRST }
        }

        #[inline(always)]
        pub const fn ix(self) -> u32 {
          self.ix
        }
      }

      impl $crate::arena::Key for $name {
        #[inline(always)]
        fn new(ix: u32, gen: $crate::arena::Gen) -> Self {
          $name { ix, gen }
        }

        #[inline(always)]
        fn ix(self) -> u32 {
          self.ix
        }

        #[inline(always)]
        fn gen(self) -> $crate::arena::Gen {
          self.gen
        }
      }

      impl Default for $name {
        fn default() -> Self {
          <$name as $crate::arena::Key>::null()
        }
      }

      impl std::fmt::Debug for $name {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
          if $crate::arena::Gen::CHECKED {
            write!(f, "{}({}g{})", stringify!($name), self.ix, self.gen.raw())
          } else {
            write!(f, "{}({})", stringify!($name), self.ix)
          }
        }
      }
    )*
  };
}

/// A key plus the version of its slot at the time it was taken: unlike a bare key it can still
/// tell its element apart from a later one occupying the same slot.  For worklists and other
/// key collections held across removals; mesh topology itself stores bare keys.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Versioned<K> {
  key: K,
  version: u32,
}

#[derive(Clone, Default)]
struct Bits(Vec<u64>);

impl Bits {
  fn ones(len: usize) -> Self {
    let mut words = vec![!0u64; len.div_ceil(64)];
    if len % 64 != 0 {
      *words.last_mut().unwrap() = (1u64 << (len % 64)) - 1;
    }
    Bits(words)
  }

  #[inline(always)]
  fn get(&self, ix: usize) -> bool {
    self
      .0
      .get(ix >> 6)
      .is_some_and(|w| (w >> (ix & 63)) & 1 != 0)
  }

  #[inline]
  fn set(&mut self, ix: usize) {
    if self.0.len() <= ix >> 6 {
      self.0.resize((ix >> 6) + 1, 0);
    }
    self.0[ix >> 6] |= 1 << (ix & 63);
  }

  /// Returns whether the bit was set.
  #[inline]
  fn clear(&mut self, ix: usize) -> bool {
    match self.0.get_mut(ix >> 6) {
      Some(w) => {
        let was = (*w >> (ix & 63)) & 1 != 0;
        *w &= !(1 << (ix & 63));
        was
      }
      None => false,
    }
  }
}

/// Yields the occupied `(key, item)` pairs of a slot-ordered iterator.
pub struct Occupied<'a, K, I> {
  slots: Enumerate<I>,
  live: Option<&'a Bits>,
  gens: Option<&'a Versions>,
  remaining: usize,
  _k: PhantomData<fn() -> K>,
}

impl<'a, K, I: Clone> Clone for Occupied<'a, K, I> {
  fn clone(&self) -> Self {
    Occupied {
      slots: self.slots.clone(),
      live: self.live,
      gens: self.gens,
      remaining: self.remaining,
      _k: PhantomData,
    }
  }
}

impl<'a, K: Key, I: Iterator> Iterator for Occupied<'a, K, I> {
  type Item = (K, I::Item);

  #[inline]
  fn next(&mut self) -> Option<Self::Item> {
    loop {
      let (ix, item) = self.slots.next()?;
      if self.live.is_none_or(|live| live.get(ix)) {
        self.remaining -= 1;
        return Some((
          K::new(ix as u32, Gen::of(self.gens.map_or(1, |g| g.get(ix)))),
          item,
        ));
      }
    }
  }

  #[inline]
  fn size_hint(&self) -> (usize, Option<usize>) {
    (self.remaining, Some(self.remaining))
  }
}

impl<'a, K: Key, I: Iterator> ExactSizeIterator for Occupied<'a, K, I> {}

/// Slab of `V` addressed by `K`.  Values live contiguously in a plain `Vec<V>`; a removed slot
/// holds `V::default()` until an insert reuses it (most recently freed first).
#[derive(Clone)]
pub struct Arena<K, V> {
  values: Vec<V>,
  free: Vec<u32>,
  /// Occupancy; empty until the first removal and maintained from then on.
  live: Bits,
  versions: Versions,
  _k: PhantomData<fn(K) -> K>,
}

impl<K, V> Default for Arena<K, V> {
  fn default() -> Self {
    Arena {
      values: Vec::new(),
      free: Vec::new(),
      live: Bits::default(),
      versions: Versions::default(),
      _k: PhantomData,
    }
  }
}

impl<K, V: Clone + Send + Sync> Arena<K, V> {
  /// `clone`, copying the values in parallel.
  pub fn par_clone(&self, us_per_value: f32) -> Self {
    let _sized = par::sized(self.values.len() as f32 * us_per_value);
    Arena {
      values: par::par_map(self.values.len(), 4096, |i| self.values[i].clone()),
      free: self.free.clone(),
      live: self.live.clone(),
      versions: self.versions.clone(),
      _k: PhantomData,
    }
  }
}

impl<K: Key, V> Arena<K, V> {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn with_capacity(capacity: usize) -> Self {
    Self::from_vec(Vec::with_capacity(capacity))
  }

  /// Slot `i` holds `values[i]` under `K::dense(i)`.
  pub fn from_vec(values: Vec<V>) -> Self {
    Arena {
      values,
      ..Self::default()
    }
  }

  /// Like collecting into `from_vec`, with each value built knowing its own key.
  pub fn from_iter_with_key<T>(
    iter: impl IntoIterator<Item = T>,
    mut f: impl FnMut(T, K) -> V,
  ) -> Self {
    Self::from_vec(
      iter
        .into_iter()
        .enumerate()
        .map(|(ix, item)| f(item, K::dense(ix as u32)))
        .collect(),
    )
  }

  #[inline]
  pub fn len(&self) -> usize {
    self.values.len() - self.free.len()
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    self.len() == 0
  }

  /// One past the highest slot index ever handed out.
  #[inline]
  pub fn slot_count(&self) -> usize {
    self.values.len()
  }

  pub fn capacity(&self) -> usize {
    self.values.capacity()
  }

  #[inline]
  pub fn is_dense(&self) -> bool {
    self.free.is_empty()
  }

  /// Every value in key order, if no slot is vacant.
  #[inline]
  pub fn as_slice(&self) -> Option<&[V]> {
    self.is_dense().then_some(&self.values[..])
  }

  #[inline]
  pub fn as_mut_slice(&mut self) -> Option<&mut [V]> {
    self.is_dense().then_some(&mut self.values[..])
  }

  /// Every slot in key order; vacant ones hold `V::default()`.
  #[inline]
  pub fn slots(&self) -> &[V] {
    &self.values
  }

  #[inline]
  pub fn slots_mut(&mut self) -> &mut [V] {
    &mut self.values
  }

  /// The key of slot `ix < slot_count()`, if occupied.
  #[inline]
  pub fn slot_key(&self, ix: usize) -> Option<K> {
    self
      .occupied(ix)
      .then(|| K::new(ix as u32, Gen::of(self.versions.get(ix))))
  }

  pub fn reserve(&mut self, additional: usize) {
    let needed = additional.saturating_sub(self.free.len());
    self.values.reserve(needed);
  }

  /// Room for exactly `additional` more inserts; vacant slots are reused first.
  pub fn reserve_exact(&mut self, additional: usize) {
    let needed = additional.saturating_sub(self.free.len());
    self.values.reserve_exact(needed);
  }

  pub fn shrink_to_fit(&mut self) {
    self.values.shrink_to_fit();
    self.free.shrink_to_fit();
  }

  #[inline(always)]
  fn occupied(&self, ix: usize) -> bool {
    self.free.is_empty() || self.live.get(ix)
  }

  #[inline(always)]
  #[track_caller]
  fn check(&self, key: K) {
    if Gen::CHECKED {
      let ix = key.ix() as usize;
      if ix < self.values.len() && self.occupied(ix) && Gen::of(self.versions.get(ix)) != key.gen()
      {
        panic!(
          "stale key {key:?}: its slot now holds generation {}",
          self.versions.get(ix)
        );
      }
    }
  }

  #[inline]
  #[track_caller]
  pub fn contains_key(&self, key: K) -> bool {
    self.check(key);
    let ix = key.ix() as usize;
    ix < self.values.len() && self.occupied(ix)
  }

  #[inline]
  #[track_caller]
  pub fn get(&self, key: K) -> Option<&V> {
    if self.contains_key(key) {
      Some(&self.values[key.ix() as usize])
    } else {
      None
    }
  }

  #[inline]
  #[track_caller]
  pub fn get_mut(&mut self, key: K) -> Option<&mut V> {
    if self.contains_key(key) {
      Some(&mut self.values[key.ix() as usize])
    } else {
      None
    }
  }

  /// # Safety
  /// `key` must refer to a live element of this arena.
  #[inline(always)]
  #[track_caller]
  pub unsafe fn get_unchecked(&self, key: K) -> &V {
    if Gen::CHECKED {
      return &self[key];
    }
    self.values.get_unchecked(key.ix() as usize)
  }

  /// # Safety
  /// `key` must refer to a live element of this arena.
  #[inline(always)]
  #[track_caller]
  pub unsafe fn get_unchecked_mut(&mut self, key: K) -> &mut V {
    if Gen::CHECKED {
      return &mut self[key];
    }
    self.values.get_unchecked_mut(key.ix() as usize)
  }

  #[inline]
  pub fn insert(&mut self, value: V) -> K {
    self.insert_with_key(|_| value)
  }

  #[inline]
  pub fn insert_with_key(&mut self, f: impl FnOnce(K) -> V) -> K {
    match self.free.last() {
      Some(&ix) => {
        let key = K::new(ix, Gen::of(self.versions.get(ix as usize)));
        self.values[ix as usize] = f(key);
        self.free.pop();
        self.live.set(ix as usize);
        key
      }
      None => {
        let ix = self.values.len();
        let key = K::new(ix as u32, Gen::of(self.versions.get(ix)));
        self.values.push(f(key));
        if !self.live.0.is_empty() {
          self.live.set(ix);
        }
        key
      }
    }
  }

  /// `key` must be live.
  #[inline]
  #[track_caller]
  pub fn versioned(&self, key: K) -> Versioned<K> {
    debug_assert!(self.contains_key(key));
    Versioned {
      key,
      version: self.versions.get(key.ix() as usize),
    }
  }

  pub fn versioned_keys(&self) -> impl ExactSizeIterator<Item = Versioned<K>> + '_ {
    self.keys().map(|key| self.versioned(key))
  }

  /// The key, if the element it was taken for still exists.
  #[inline]
  pub fn resolve(&self, versioned: Versioned<K>) -> Option<K> {
    let ix = versioned.key.ix() as usize;
    (ix < self.values.len() && self.occupied(ix) && self.versions.get(ix) == versioned.version)
      .then_some(versioned.key)
  }

  fn occupied_iter<I: Iterator>(&self, slots: I) -> Occupied<'_, K, I> {
    Occupied {
      slots: slots.enumerate(),
      live: (!self.free.is_empty()).then_some(&self.live),
      gens: Some(&self.versions),
      remaining: self.len(),
      _k: PhantomData,
    }
  }

  pub fn iter(&self) -> Occupied<'_, K, std::slice::Iter<'_, V>> {
    self.occupied_iter(self.values.iter())
  }

  pub fn iter_mut(&mut self) -> Occupied<'_, K, std::slice::IterMut<'_, V>> {
    let remaining = self.len();
    Occupied {
      slots: self.values.iter_mut().enumerate(),
      live: (!self.free.is_empty()).then_some(&self.live),
      gens: Some(&self.versions),
      remaining,
      _k: PhantomData,
    }
  }

  pub fn keys(&self) -> impl ExactSizeIterator<Item = K> + Clone + '_ {
    self.iter().map(|(k, _)| k)
  }

  pub fn values(&self) -> impl ExactSizeIterator<Item = &V> + Clone + '_ {
    self.iter().map(|(_, v)| v)
  }

  pub fn values_mut(&mut self) -> impl ExactSizeIterator<Item = &mut V> + '_ {
    self.iter_mut().map(|(_, v)| v)
  }
}

/// Crate-private so that elements with side-map data can only be removed through owners that
/// clear that data too; a reused slot would otherwise inherit it.
impl<K: Key, V: Default> Arena<K, V> {
  #[track_caller]
  pub(crate) fn remove(&mut self, key: K) -> Option<V> {
    if !self.contains_key(key) {
      return None;
    }
    let ix = key.ix() as usize;
    if self.live.0.is_empty() {
      self.live = Bits::ones(self.values.len());
    }
    self.live.clear(ix);
    self.free.push(ix as u32);
    self.versions.bump(ix);
    Some(std::mem::take(&mut self.values[ix]))
  }

  #[allow(dead_code)]
  pub(crate) fn retain(&mut self, mut keep: impl FnMut(K, &mut V) -> bool) {
    for ix in 0..self.values.len() {
      if !self.occupied(ix) {
        continue;
      }
      let key = K::new(ix as u32, Gen::of(self.versions.get(ix)));
      if !keep(key, &mut self.values[ix]) {
        self.remove(key);
      }
    }
  }

  #[allow(dead_code)]
  pub(crate) fn clear(&mut self) {
    self.versions.bump_all(self.values.len());
    self.values.clear();
    self.free.clear();
    self.live.0.clear();
  }
}

impl<K: Key, V> Index<K> for Arena<K, V> {
  type Output = V;

  #[inline]
  #[track_caller]
  fn index(&self, key: K) -> &V {
    match self.get(key) {
      Some(v) => v,
      None => panic!("no element for {key:?}"),
    }
  }
}

impl<K: Key, V> IndexMut<K> for Arena<K, V> {
  #[inline]
  #[track_caller]
  fn index_mut(&mut self, key: K) -> &mut V {
    match self.get_mut(key) {
      Some(v) => v,
      None => panic!("no element for {key:?}"),
    }
  }
}

pub struct IntoIter<K, V> {
  slots: Enumerate<std::vec::IntoIter<V>>,
  live: Option<Bits>,
  versions: Versions,
  _k: PhantomData<fn() -> K>,
}

impl<K: Key, V> Iterator for IntoIter<K, V> {
  type Item = (K, V);

  fn next(&mut self) -> Option<Self::Item> {
    loop {
      let (ix, value) = self.slots.next()?;
      if self.live.as_ref().is_none_or(|live| live.get(ix)) {
        return Some((K::new(ix as u32, Gen::of(self.versions.get(ix))), value));
      }
    }
  }
}

impl<K: Key, V> IntoIterator for Arena<K, V> {
  type Item = (K, V);
  type IntoIter = IntoIter<K, V>;

  fn into_iter(self) -> Self::IntoIter {
    IntoIter {
      slots: self.values.into_iter().enumerate(),
      live: (!self.free.is_empty()).then_some(self.live),
      versions: self.versions,
      _k: PhantomData,
    }
  }
}

impl<'a, K: Key, V> IntoIterator for &'a Arena<K, V> {
  type Item = (K, &'a V);
  type IntoIter = Occupied<'a, K, std::slice::Iter<'a, V>>;

  fn into_iter(self) -> Self::IntoIter {
    self.iter()
  }
}

impl<'a, K: Key, V> IntoIterator for &'a mut Arena<K, V> {
  type Item = (K, &'a mut V);
  type IntoIter = Occupied<'a, K, std::slice::IterMut<'a, V>>;

  fn into_iter(self) -> Self::IntoIter {
    self.iter_mut()
  }
}

impl<K: Key, V: Debug> Debug for Arena<K, V> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_map().entries(self.iter()).finish()
  }
}

/// Sparse per-key data for the elements of some `Arena<K, _>`: a `Vec<V>` indexed by slot plus a
/// presence bit each.  Absent slots hold `V::default()`.
#[derive(Clone)]
pub struct SideMap<K, V> {
  values: Vec<V>,
  present: Bits,
  len: usize,
  gens: SideGens,
  _k: PhantomData<fn(K) -> K>,
}

impl<K, V> Default for SideMap<K, V> {
  fn default() -> Self {
    SideMap {
      values: Vec::new(),
      present: Bits::default(),
      len: 0,
      gens: SideGens::default(),
      _k: PhantomData,
    }
  }
}

impl<K: Key, V: Default> SideMap<K, V> {
  pub fn new() -> Self {
    Self::default()
  }

  /// Room for keys of slots `0..slot_count`.
  pub fn with_capacity(slot_count: usize) -> Self {
    let mut map = Self::default();
    map.set_capacity(slot_count);
    map
  }

  /// `values[i]` is present under `K::dense(i)`.
  pub fn from_dense(values: Vec<V>) -> Self {
    SideMap {
      present: Bits::ones(values.len()),
      len: values.len(),
      values,
      ..Self::default()
    }
  }

  /// Every value in key order, if slots `0..n` are all present.
  #[inline]
  pub fn as_slice(&self) -> Option<&[V]> {
    (self.len == self.values.len()).then_some(&self.values[..])
  }

  pub fn set_capacity(&mut self, slot_count: usize) {
    self
      .values
      .reserve_exact(slot_count.saturating_sub(self.values.len()));
    let words = slot_count.div_ceil(64);
    self
      .present
      .0
      .reserve_exact(words.saturating_sub(self.present.0.len()));
  }

  pub fn capacity(&self) -> usize {
    self.values.capacity()
  }

  #[inline]
  pub fn len(&self) -> usize {
    self.len
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    self.len == 0
  }

  pub fn clear(&mut self) {
    self.values.clear();
    self.present.0.clear();
    self.len = 0;
  }

  pub fn shrink_to_fit(&mut self) {
    self.values.shrink_to_fit();
    self.present.0.shrink_to_fit();
  }

  /// Checked builds: an entry and a key of different generations describe different elements
  /// that happen to share a slot.
  #[inline(always)]
  #[track_caller]
  fn check(&self, key: K) {
    if Gen::CHECKED {
      let ix = key.ix() as usize;
      if self.present.get(ix) && self.gens.get(ix) != key.gen() {
        panic!(
          "key {key:?} aliases a side-map entry written for generation {} of its slot",
          self.gens.get(ix).raw()
        );
      }
    }
  }

  #[inline]
  #[track_caller]
  pub fn contains_key(&self, key: K) -> bool {
    self.check(key);
    self.present.get(key.ix() as usize)
  }

  #[inline]
  #[track_caller]
  pub fn get(&self, key: K) -> Option<&V> {
    if self.contains_key(key) {
      Some(&self.values[key.ix() as usize])
    } else {
      None
    }
  }

  #[inline]
  #[track_caller]
  pub fn get_mut(&mut self, key: K) -> Option<&mut V> {
    if self.contains_key(key) {
      Some(&mut self.values[key.ix() as usize])
    } else {
      None
    }
  }

  #[inline]
  pub fn insert(&mut self, key: K, value: V) -> Option<V> {
    let ix = key.ix() as usize;
    self.gens.set(ix, key.gen());
    if ix == self.values.len() {
      self.values.push(value);
      self.present.set(ix);
      self.len += 1;
      return None;
    }
    if ix > self.values.len() {
      self.values.resize_with(ix + 1, V::default);
    }
    let old = std::mem::replace(&mut self.values[ix], value);
    if self.present.get(ix) {
      return Some(old);
    }
    self.present.set(ix);
    self.len += 1;
    None
  }

  #[inline]
  pub fn remove(&mut self, key: K) -> Option<V> {
    let ix = key.ix() as usize;
    if Gen::CHECKED && self.present.get(ix) && self.gens.get(ix) > key.gen() {
      self.check(key);
    }
    if !self.present.clear(ix) {
      return None;
    }
    self.len -= 1;
    Some(std::mem::take(&mut self.values[ix]))
  }

  pub fn retain(&mut self, mut keep: impl FnMut(K, &mut V) -> bool) {
    for ix in 0..self.values.len() {
      if !self.present.get(ix) {
        continue;
      }
      let key = K::new(ix as u32, self.gens.get(ix));
      if !keep(key, &mut self.values[ix]) {
        self.remove(key);
      }
    }
  }

  pub fn iter(&self) -> Occupied<'_, K, std::slice::Iter<'_, V>> {
    Occupied {
      slots: self.values.iter().enumerate(),
      live: (self.len != self.values.len()).then_some(&self.present),
      gens: self.gens.versions(),
      remaining: self.len,
      _k: PhantomData,
    }
  }

  pub fn iter_mut(&mut self) -> Occupied<'_, K, std::slice::IterMut<'_, V>> {
    Occupied {
      live: (self.len != self.values.len()).then_some(&self.present),
      slots: self.values.iter_mut().enumerate(),
      gens: self.gens.versions(),
      remaining: self.len,
      _k: PhantomData,
    }
  }

  pub fn keys(&self) -> impl ExactSizeIterator<Item = K> + Clone + '_ {
    self.iter().map(|(k, _)| k)
  }

  pub fn values(&self) -> impl ExactSizeIterator<Item = &V> + Clone + '_ {
    self.iter().map(|(_, v)| v)
  }

  pub fn values_mut(&mut self) -> impl ExactSizeIterator<Item = &mut V> + '_ {
    self.iter_mut().map(|(_, v)| v)
  }
}

impl<K: Key, V: Default> Index<K> for SideMap<K, V> {
  type Output = V;

  #[inline]
  #[track_caller]
  fn index(&self, key: K) -> &V {
    match self.get(key) {
      Some(v) => v,
      None => panic!("no side-map entry for {key:?}"),
    }
  }
}

impl<K: Key, V: Default> IndexMut<K> for SideMap<K, V> {
  #[inline]
  #[track_caller]
  fn index_mut(&mut self, key: K) -> &mut V {
    match self.get_mut(key) {
      Some(v) => v,
      None => panic!("no side-map entry for {key:?}"),
    }
  }
}

impl<K: Key, V: Default> Extend<(K, V)> for SideMap<K, V> {
  fn extend<I: IntoIterator<Item = (K, V)>>(&mut self, iter: I) {
    for (key, value) in iter {
      self.insert(key, value);
    }
  }
}

impl<K: Key, V: Default> FromIterator<(K, V)> for SideMap<K, V> {
  fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
    let mut map = Self::default();
    map.extend(iter);
    map
  }
}

impl<'a, K: Key, V: Default> IntoIterator for &'a SideMap<K, V> {
  type Item = (K, &'a V);
  type IntoIter = Occupied<'a, K, std::slice::Iter<'a, V>>;

  fn into_iter(self) -> Self::IntoIter {
    self.iter()
  }
}

impl<K: Key, V: Default + Debug> Debug for SideMap<K, V> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_map().entries(self.iter()).finish()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  arena_key! {
    struct TestKey;
  }

  #[test]
  fn arena_reuses_freed_slots_and_tracks_liveness() {
    let mut arena: Arena<TestKey, String> = Arena::from_vec(vec!["a".into(), "b".into()]);
    let c = arena.insert("c".into());
    assert_eq!(c.ix(), 2);
    assert!(arena.as_slice().is_some());

    let (a, b) = (TestKey::dense(0), TestKey::dense(1));
    assert_eq!(arena.remove(a).as_deref(), Some("a"));
    assert_eq!(arena.remove(a), None);
    assert_eq!(arena.remove(c).as_deref(), Some("c"));
    assert!(arena.get(c).is_none() && arena.as_slice().is_none());
    assert_eq!(arena.len(), 1);
    assert_eq!(arena.iter().collect::<Vec<_>>(), [(b, &"b".to_owned())]);

    let d = arena.insert("d".into());
    let e = arena.insert("e".into());
    let f = arena.insert("f".into());
    assert_eq!([d.ix(), e.ix(), f.ix()], [2, 0, 3]);
    assert!(arena.is_dense());
    assert_eq!(
      arena.values().map(String::as_str).collect::<String>(),
      "ebdf"
    );
    assert_eq!(arena.iter().len(), 4);

    arena.retain(|_, v| v.as_str() != "b");
    assert_eq!(arena.keys().collect::<Vec<_>>(), [e, d, f]);
  }

  #[cfg(any(debug_assertions, feature = "checked_keys"))]
  #[test]
  #[should_panic(expected = "stale key")]
  fn checked_arena_panics_on_reused_slot() {
    let mut arena: Arena<TestKey, u32> = Arena::new();
    let a = arena.insert(1);
    arena.remove(a);
    arena.insert(2);
    arena.get(a);
  }

  #[test]
  fn side_map_is_sparse() {
    let mut map: SideMap<TestKey, f32> = SideMap::from_dense(vec![1., 2.]);
    assert_eq!(map.as_slice(), Some(&[1., 2.][..]));
    let far = TestKey::dense(70);
    assert_eq!(map.insert(far, 3.), None);
    assert_eq!(map.insert(far, 4.), Some(3.));
    assert_eq!(map.len(), 3);
    assert_eq!(map.get(TestKey::dense(5)), None);
    assert_eq!(map.remove(TestKey::dense(0)), Some(1.));
    assert_eq!(map.remove(TestKey::dense(0)), None);
    assert_eq!(
      map.iter().map(|(k, &v)| (k.ix(), v)).collect::<Vec<_>>(),
      [(1, 2.), (70, 4.)]
    );
  }
}
