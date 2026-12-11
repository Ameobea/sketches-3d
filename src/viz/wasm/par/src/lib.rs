//! Scoped data-parallel kernels. The outermost `par_for` opens a region: the calling thread plus
//! whatever helpers the host grants work until it's done; with no helpers it's a plain loop. A
//! `par_for` or `par_join` inside a region publishes its job to that region's table, so nesting
//! and recursion spread over the same helpers, and a thread waiting on its own job runs others'.
//!
//! Helpers on wasm are other instances of this module over the same linear memory, each with its
//! own stack and TLS, so a body sees fresh `thread_local!`s there and must not touch `Rc`s or
//! interpreter state: `Sync` captures only. Results must not depend on which thread ran a chunk.
//! Allocation goes through one global lock, so keep it out of per-item paths. Publishing costs
//! a table scan and idle threads poll, so fork tasks of ~100 µs and up, not per item.

use std::{
  cell::Cell,
  ops::Range,
  ptr::null_mut,
  sync::{
    atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering::SeqCst},
    Mutex,
  },
  time::Duration,
};

/// Texels per claimed chunk for loops doing a few taps or arithmetic ops per texel.
pub const TEXEL_GRAIN: usize = 4096;
/// Items per claimed chunk for BVH point queries (~1 µs each).
pub const QUERY_GRAIN: usize = 256;

const SLOTS: usize = 64;
/// Bounds the stack a thread can pile up by helping from inside a job it's already helping.
const MAX_HELP_DEPTH: u32 = 12;

thread_local! {
  static REGION: Cell<*const Region> = const { Cell::new(std::ptr::null()) };
  static INLINE: Cell<bool> = const { Cell::new(false) };
  static HELP_DEPTH: Cell<u32> = const { Cell::new(0) };
  static IS_HELPER: Cell<bool> = const { Cell::new(false) };
}

static HELPER_PANIC: Mutex<String> = Mutex::new(String::new());

/// A helper has no console to report a panic to, so its message is kept for the owner to raise.
/// Returns whether this thread is a helper.
pub fn note_helper_panic(info: &std::panic::PanicHookInfo) -> bool {
  if IS_HELPER.get() {
    *HELPER_PANIC.lock().unwrap() = info.to_string();
  }
  IS_HELPER.get()
}

struct Job<'a> {
  next: AtomicUsize,
  n: usize,
  grain: usize,
  body: &'a (dyn Fn(Range<usize>) + Sync),
}

/// A thread raises `refs` before reading `job` and the publisher clears `job` before waiting for
/// `refs` to drain, so a job can't be freed under a thread looking at it.
struct Slot {
  busy: AtomicBool,
  refs: AtomicU32,
  job: AtomicPtr<Job<'static>>,
}

/// The host stops a region by writing to its first word: 1 when the owner is being torn down,
/// 2 when a helper trapped.
#[repr(C)]
pub struct Region {
  stop: AtomicU32,
  closed: AtomicBool,
  slots: [Slot; SLOTS],
}

impl Region {
  fn new() -> Self {
    Region {
      stop: AtomicU32::new(0),
      closed: AtomicBool::new(false),
      slots: [const {
        Slot {
          busy: AtomicBool::new(false),
          refs: AtomicU32::new(0),
          job: AtomicPtr::new(null_mut()),
        }
      }; SLOTS],
    }
  }

  fn stopped(&self) -> bool {
    self.stop.load(SeqCst) != 0
  }

  fn drain(&self, job: &Job) {
    while !self.stopped() {
      let start = job.next.fetch_add(job.grain, SeqCst);
      if start >= job.n {
        break;
      }
      (job.body)(start..(start + job.grain).min(job.n));
    }
  }

  fn help(&self) -> bool {
    let mut helped = false;
    for s in &self.slots {
      if s.job.load(SeqCst).is_null() {
        continue;
      }
      s.refs.fetch_add(1, SeqCst);
      if let Some(job) = unsafe { s.job.load(SeqCst).as_ref() } {
        if job.next.load(SeqCst) < job.n {
          self.drain(job);
          helped = true;
        }
      }
      s.refs.fetch_sub(1, SeqCst);
    }
    helped
  }

  /// Runs published jobs until `done`; false if the region was stopped first.
  fn work_until(&self, done: impl Fn() -> bool) -> bool {
    let depth = HELP_DEPTH.get();
    let mut idle = 0u32;
    while !done() {
      if self.stopped() {
        return false;
      }
      HELP_DEPTH.set(depth + 1);
      let helped = depth < MAX_HELP_DEPTH && self.help();
      HELP_DEPTH.set(depth);
      idle = if helped { 0 } else { idle + 1 };
      match idle {
        0 => {}
        1..64 => std::hint::spin_loop(),
        _ => std::thread::sleep(Duration::from_micros(50)),
      }
    }
    true
  }

  /// Returns once every claimed chunk of `job` is done; false if the region was stopped.
  fn run(&self, job: &Job) -> bool {
    let Some(slot) = self.slots.iter().find(|s| !s.busy.swap(true, SeqCst)) else {
      (job.body)(0..job.n);
      return true;
    };
    slot
      .job
      .store(job as *const Job as *mut Job<'static>, SeqCst);
    self.drain(job);
    slot.job.store(null_mut(), SeqCst);
    let finished = self.work_until(|| slot.refs.load(SeqCst) == 0);
    slot.busy.store(false, SeqCst);
    finished
  }

  fn run_root(&self, job: &Job) {
    REGION.set(self);
    self.run(job);
    REGION.set(std::ptr::null());
    self.closed.store(true, SeqCst);
  }

  fn help_until_closed(&self) {
    REGION.set(self);
    self.work_until(|| self.closed.load(SeqCst));
    REGION.set(std::ptr::null());
  }
}

#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
mod host {
  use wasm_bindgen::prelude::*;

  use super::*;

  #[wasm_bindgen(module = "src/geoscript/kernelHost")]
  extern "C" {
    /// Offers the region to the helpers; false when none are attached.
    fn geoscript_par_begin(region: *const u8) -> bool;
    /// Withdraws the region and blocks until every helper has left it; true if one trapped.
    fn geoscript_par_end() -> bool;
  }

  pub fn root(job: &Job) {
    let region = Region::new();
    if !geoscript_par_begin(&region as *const Region as *const u8) {
      return (job.body)(0..job.n);
    }
    region.run_root(job);
    if geoscript_par_end() {
      panic!("kernel helper: {}", HELPER_PANIC.lock().unwrap());
    }
    if region.stopped() {
      panic!("parallel region aborted");
    }
  }

  #[no_mangle]
  pub unsafe extern "C" fn geoscript_par_helper(region: *const Region) {
    IS_HELPER.set(true);
    (*region).help_until_closed();
  }
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
mod host {
  pub fn root(job: &super::Job) {
    (job.body)(0..job.n)
  }
}

#[cfg(not(target_arch = "wasm32"))]
mod host {
  use super::*;

  pub fn root(job: &Job) {
    let region = Region::new();
    let helpers = std::thread::available_parallelism().map_or(1, |n| n.get() - 1);
    std::thread::scope(|s| {
      for _ in 0..helpers {
        s.spawn(|| region.help_until_closed());
      }
      region.run_root(job);
    });
  }
}

/// Calls `body` over disjoint subranges of `0..n`, at most `grain` items each, covering it once.
pub fn par_for(n: usize, grain: usize, body: impl Fn(Range<usize>) + Sync) {
  let grain = grain.max(1);
  if n <= grain || INLINE.get() {
    return body(0..n);
  }
  let job = Job {
    next: AtomicUsize::new(0),
    n,
    grain,
    body: &body,
  };
  match unsafe { REGION.get().as_ref() } {
    None => host::root(&job),
    Some(region) => {
      if !region.run(&job) {
        panic!("parallel region aborted");
      }
    }
  }
}

/// Runs both, possibly at once. Each call publishes a job, so stop forking once the halves are
/// small.
pub fn par_join<A: Send, B: Send>(
  a: impl FnOnce() -> A + Send,
  b: impl FnOnce() -> B + Send,
) -> (A, B) {
  let (fa, fb) = (Mutex::new(Some(a)), Mutex::new(Some(b)));
  let (ra, rb) = (Mutex::new(None), Mutex::new(None));
  par_for(2, 1, |r| {
    for i in r {
      if i == 0 {
        *ra.lock().unwrap() = Some(fa.lock().unwrap().take().unwrap()());
      } else {
        *rb.lock().unwrap() = Some(fb.lock().unwrap().take().unwrap()());
      }
    }
  });
  (
    ra.into_inner().unwrap().unwrap(),
    rb.into_inner().unwrap().unwrap(),
  )
}

/// Runs `f` with regions forced inline, for comparing against the parallel result.
#[cfg(not(target_arch = "wasm32"))]
pub fn serially<T>(f: impl FnOnce() -> T) -> T {
  INLINE.set(true);
  let out = f();
  INLINE.set(false);
  out
}

struct Out<T>(*mut T);
unsafe impl<T: Send> Sync for Out<T> {}

/// Hands out `out` in consecutive `len`-sized pieces (the last may be short) with their index:
/// for row- or block-shaped work, or anything wanting scratch state per piece.
pub fn par_chunks_mut<T: Send>(out: &mut [T], len: usize, f: impl Fn(usize, &mut [T]) + Sync) {
  let (slots, total) = (Out(out.as_mut_ptr()), out.len());
  par_for(total.div_ceil(len), 1, |r| {
    let slots = &slots;
    for c in r {
      let start = c * len;
      f(c, unsafe {
        std::slice::from_raw_parts_mut(slots.0.add(start), len.min(total - start))
      })
    }
  });
}

/// `f(y, row)` for each `w`-wide row of `out`, claimed in bands big enough that a small
/// texture is one band and runs inline.
pub fn par_rows<T: Send>(out: &mut [T], w: usize, f: impl Fn(usize, &mut [T]) + Sync) {
  let band = TEXEL_GRAIN.div_ceil(w);
  par_chunks_mut(out, band * w, |b, rows| {
    for (y, row) in rows.chunks_mut(w).enumerate() {
      f(b * band + y, row)
    }
  });
}

/// `planes[c][i] = f(i)?[c]` over equal-length planes; `None` leaves texel `i` as it was.
pub fn par_fill_planes(
  planes: &mut [Vec<f32>],
  grain: usize,
  f: impl Fn(usize) -> Option<[f32; 4]> + Sync,
) {
  let n = planes.first().map_or(0, Vec::len);
  assert!(planes.len() <= 4 && planes.iter().all(|p| p.len() == n));
  let slots: Vec<Out<f32>> = planes.iter_mut().map(|p| Out(p.as_mut_ptr())).collect();
  par_for(n, grain, |r| {
    for i in r {
      if let Some(v) = f(i) {
        for (slot, v) in slots.iter().zip(v) {
          unsafe { *slot.0.add(i) = v }
        }
      }
    }
  });
}

/// `out[i] = f(i)` for every slot.
pub fn par_fill<T: Send>(out: &mut [T], grain: usize, f: impl Fn(usize) -> T + Sync) {
  let slots = Out(out.as_mut_ptr());
  par_for(out.len(), grain, |r| {
    let slots = &slots;
    for i in r {
      unsafe { *slots.0.add(i) = f(i) }
    }
  });
}

/// `(0..n).map(f).collect()`, in index order.
pub fn par_map<T: Send>(n: usize, grain: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
  let mut out: Vec<T> = Vec::with_capacity(n);
  let slots = Out(out.as_mut_ptr());
  par_for(n, grain, |r| {
    let slots = &slots;
    for i in r {
      unsafe { slots.0.add(i).write(f(i)) }
    }
  });
  unsafe { out.set_len(n) };
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sum_tree(lo: u64, hi: u64) -> u64 {
    if hi - lo <= 512 {
      return (lo..hi).sum();
    }
    let mid = (lo + hi) / 2;
    let (a, b) = par_join(|| sum_tree(lo, mid), || sum_tree(mid, hi));
    a + b
  }

  #[test]
  fn covers_every_index_once_through_nesting_and_recursion() {
    let hits: Vec<AtomicU32> = (0..100_003).map(|_| AtomicU32::new(0)).collect();
    par_for(hits.len(), 5000, |r| {
      par_for(r.len(), 8, |inner| {
        for i in inner {
          hits[r.start + i].fetch_add(1, SeqCst);
        }
      })
    });
    assert!(hits.iter().all(|h| h.load(SeqCst) == 1));
    assert_eq!(
      par_map(1000, 7, |i| i * i),
      (0..1000).map(|i| i * i).collect::<Vec<_>>()
    );
    assert_eq!(sum_tree(0, 1 << 20), (1u64 << 20) * ((1 << 20) - 1) / 2);
    let sums = par_map(8, 1, |i| sum_tree(0, 1 << (12 + i)));
    assert_eq!(
      sums,
      serially(|| par_map(8, 1, |i| sum_tree(0, 1 << (12 + i))))
    );
  }
}
