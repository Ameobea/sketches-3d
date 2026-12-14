//! Scoped data-parallel kernels. The outermost `par_for` opens a region: the calling thread plus
//! whatever helpers the host grants work until it's done; with no helpers it's a plain loop. A
//! `par_for` or `par_join` inside a region publishes its job to that region's table, so nesting
//! and recursion spread over the same helpers, and a thread waiting on its own job runs others'.
//!
//! Helpers on wasm are other instances of this module over the same linear memory, each with its
//! own stack and TLS, so a body sees fresh `thread_local!`s there and must not touch `Rc`s or
//! interpreter state: `Sync` captures only. Results must not depend on which thread ran a chunk.
//! Allocation goes through one global lock, so keep it out of per-item paths. Publishing costs
//! a table scan and a wake, so fork tasks of tens of µs and up, not per item.

#![cfg_attr(
  all(target_arch = "wasm32", not(target_feature = "atomics")),
  allow(dead_code, unused_imports)
)]

use std::{
  cell::Cell,
  ops::Range,
  ptr::null_mut,
  sync::{
    atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering::SeqCst},
    Condvar, Mutex,
  },
  time::Duration,
};

/// Texels per claimed chunk for loops doing a few taps or arithmetic ops per texel.
pub const TEXEL_GRAIN: usize = 4096;
/// Items per claimed chunk for BVH point queries (~1 µs each).
pub const QUERY_GRAIN: usize = 256;

const SLOTS: usize = 64;
/// Helpers for a region nobody sized with `work`.
const UNSIZED_HELPERS: u32 = 7;
/// What one more helper has to save to be worth waking, holding a core and lingering; measured
/// curves stop paying at about `sqrt(work / this)` helpers.
const HELPER_COST_US: f32 = 100.;
/// Bounds the stack a thread can pile up by helping from inside a job it's already helping.
const MAX_HELP_DEPTH: u32 = 12;
/// C++ callers hold plain mutexes across parallel loops, so a thread waiting on its own job
/// there must not pick up another job that could take the same lock.
const ISOLATED_WAITS: bool = cfg!(target_os = "emscripten");
/// Polls of the event counter before an idle thread blocks.
const SPINS: u32 = 2000;

thread_local! {
  static REGION: Cell<*const Region> = const { Cell::new(std::ptr::null()) };
  static INLINE: Cell<bool> = const { Cell::new(false) };
  static WORK_US: Cell<Option<f32>> = const { Cell::new(None) };
  static HELP_DEPTH: Cell<u32> = const { Cell::new(0) };
  static IS_HELPER: Cell<bool> = const { Cell::new(false) };
}

static HELPER_PANIC: Mutex<String> = Mutex::new(String::new());
/// What `HELPER_PANIC` holds for each region, reserved up front: a helper out of memory can't
/// allocate the room to say so.
const HELPER_PANIC_ROOM: usize = 2048;

/// Writes into a `String`'s spare capacity and drops what doesn't fit, never allocating.
struct Bounded<'a>(&'a mut String);

impl std::fmt::Write for Bounded<'_> {
  fn write_str(&mut self, s: &str) -> std::fmt::Result {
    let mut end = s.len().min(self.0.capacity() - self.0.len());
    while !s.is_char_boundary(end) {
      end -= 1;
    }
    self.0.push_str(&s[..end]);
    Ok(())
  }
}

/// Keeps a helper's message for its owner to raise (the first one: helpers waiting on the failed
/// one's job fail after it), without allocating. Does nothing off a helper.
pub fn note_message(msg: std::fmt::Arguments) {
  if IS_HELPER.get() {
    if let Ok(mut first) = HELPER_PANIC.lock() {
      if first.is_empty() {
        let _ = std::fmt::Write::write_fmt(&mut Bounded(&mut first), msg);
      }
    }
  }
}

/// For the panic hook. A helper has no console to report to, so its message is kept for the
/// owner to raise; an owner dying inside a region stops it so its helpers leave. Returns whether
/// this thread is a helper.
pub fn note_panic(info: &std::panic::PanicHookInfo) -> bool {
  if IS_HELPER.get() {
    note_message(format_args!("{info}"));
  } else if let Some(region) = unsafe { REGION.get().as_ref() } {
    region.stop.store(1, SeqCst);
  }
  IS_HELPER.get()
}

/// The owner's account of a stopped region.
fn aborted() -> String {
  let why = HELPER_PANIC.lock().unwrap();
  match why.is_empty() {
    true => "a kernel helper trapped without a panic message (its error is logged to the console \
             as 'kernel helper trapped')"
      .to_owned(),
    false => why.clone(),
  }
}

struct Job<'a> {
  /// Helpers this job could still use; taken back out of the region's `want` once every chunk
  /// is claimed.
  wanted: AtomicU32,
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

/// The host reads the first three words. It stops a region by writing `stop`: 1 when the owner is
/// being torn down, 2 when a helper trapped. A helper enters only by raising `inside` while it's
/// below `demand`: the helpers the open jobs could keep busy (`want`), up to what their estimated
/// work justifies (`cap`).
#[repr(C)]
pub struct Region {
  stop: AtomicU32,
  demand: AtomicU32,
  inside: AtomicU32,
  want: AtomicU32,
  cap: AtomicU32,
  closed: AtomicBool,
  /// Bumped whenever something an idle thread could be waiting for happens.
  events: AtomicU32,
  idle: Mutex<()>,
  wake: Condvar,
  #[cfg(not(target_arch = "wasm32"))]
  panic: Mutex<Option<Box<dyn std::any::Any + Send>>>,
  slots: [Slot; SLOTS],
}

impl Region {
  fn new() -> Self {
    Region {
      stop: AtomicU32::new(0),
      demand: AtomicU32::new(0),
      inside: AtomicU32::new(0),
      want: AtomicU32::new(0),
      cap: AtomicU32::new(0),
      closed: AtomicBool::new(false),
      events: AtomicU32::new(0),
      idle: Mutex::new(()),
      wake: Condvar::new(),
      #[cfg(not(target_arch = "wasm32"))]
      panic: Mutex::new(None),
      slots: [const {
        Slot {
          busy: AtomicBool::new(false),
          refs: AtomicU32::new(0),
          job: AtomicPtr::new(null_mut()),
        }
      }; SLOTS],
    }
  }

  fn wake(&self) {
    self.events.fetch_add(1, SeqCst);
    self.offer();
    self.wake.notify_all();
  }

  fn offer(&self) {
    let _idle = self.idle.lock();
    let demand = self.want.load(SeqCst).min(self.cap.load(SeqCst));
    self.demand.store(demand, SeqCst);
  }

  fn stopped(&self) -> bool {
    self.stop.load(SeqCst) != 0
  }

  fn drain(&self, job: &Job) {
    while !self.stopped() {
      let start = job.next.fetch_add(job.grain, SeqCst);
      if start >= job.n {
        self.want.fetch_sub(job.wanted.swap(0, SeqCst), SeqCst);
        self.offer();
        break;
      }
      let chunk = start..(start + job.grain).min(job.n);
      #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
      host::fault(self, job);
      #[cfg(target_arch = "wasm32")]
      (job.body)(chunk);
      // Unwinding out of here would free jobs that other threads are still running.
      #[cfg(not(target_arch = "wasm32"))]
      if let Err(payload) =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (job.body)(chunk)))
      {
        self.panic.lock().unwrap().get_or_insert(payload);
        self.stop.store(2, SeqCst);
      }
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
      if s.job.load(SeqCst).is_null() {
        self.wake();
      }
    }
    helped
  }

  /// Whether an event arrived within a short spin.
  fn spin(&self, seen: u32) -> bool {
    (0..SPINS).any(|_| {
      std::hint::spin_loop();
      self.events.load(SeqCst) != seen
    })
  }

  /// Runs published jobs until `done`; false if the region was stopped first. The host can't
  /// signal the condvar when it stops a region, hence the timeout.
  fn work_until(&self, done: impl Fn() -> bool) -> bool {
    let depth = HELP_DEPTH.get();
    loop {
      let seen = self.events.load(SeqCst);
      if done() {
        return true;
      }
      if self.stopped() {
        return false;
      }
      HELP_DEPTH.set(depth + 1);
      let helped = !ISOLATED_WAITS && depth < MAX_HELP_DEPTH && self.help();
      HELP_DEPTH.set(depth);
      if helped {
        continue;
      }
      if self.spin(seen) {
        continue;
      }
      let idle = self.idle.lock().unwrap();
      if self.events.load(SeqCst) == seen {
        drop(self.wake.wait_timeout(idle, Duration::from_millis(1)));
      }
    }
  }

  /// Returns once every chunk of `job` is done; false if the region was stopped.
  /// `announce` runs once the job is visible.
  fn run(&self, job: &Job, announce: impl FnOnce()) -> bool {
    let Some(slot) = self.slots.iter().find(|s| !s.busy.swap(true, SeqCst)) else {
      (job.body)(0..job.n);
      return true;
    };
    // Before the job is visible: whoever exhausts it takes `wanted` back out of `want`.
    self.want.fetch_add(job.wanted.load(SeqCst), SeqCst);
    // A helper's estimate is its region's owner's, which it can't see.
    if !IS_HELPER.get() || WORK_US.get().is_some() {
      self.cap.fetch_max(helpers_worth(UNSIZED_HELPERS), SeqCst);
    }
    slot
      .job
      .store(job as *const Job as *mut Job<'static>, SeqCst);
    self.wake();
    announce();
    self.drain(job);
    slot.job.store(null_mut(), SeqCst);
    self.want.fetch_sub(job.wanted.swap(0, SeqCst), SeqCst);
    self.offer();
    // A stop can leave chunks unclaimed with no refs outstanding.
    let finished = self.work_until(|| slot.refs.load(SeqCst) == 0) && !self.stopped();
    #[cfg(not(target_arch = "wasm32"))]
    while slot.refs.load(SeqCst) != 0 {
      std::thread::yield_now();
    }
    slot.busy.store(false, SeqCst);
    finished
  }

  fn run_root(&self, job: &Job, announce: impl FnOnce()) {
    REGION.set(self);
    self.run(job, announce);
    REGION.set(std::ptr::null());
    self.closed.store(true, SeqCst);
    self.wake();
  }
}

#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
mod host {
  use super::*;

  #[cfg(not(target_os = "emscripten"))]
  mod js {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(module = "src/geoscript/kernelHost")]
    extern "C" {
      /// Offers the region to the helpers, waking up to `seats` parked ones; false when none are
      /// attached.
      pub fn geoscript_par_begin(region: *const u8, seats: u32) -> bool;
      /// Withdraws the region and blocks until every helper has left it; true if one trapped.
      pub fn geoscript_par_end() -> bool;
      /// Has up to `seats` parked helpers look at the open regions again. Callable from helpers
      /// too.
      pub fn geoscript_par_wake(seats: u32);
    }
  }

  /// The same three, supplied by `emscripten/par_lib.js`.
  #[cfg(target_os = "emscripten")]
  mod js {
    mod raw {
      extern "C" {
        pub fn geoscript_par_begin(region: *const u8, seats: u32) -> bool;
        pub fn geoscript_par_end() -> bool;
        pub fn geoscript_par_wake(seats: u32);
      }
    }
    pub fn geoscript_par_begin(region: *const u8, seats: u32) -> bool {
      unsafe { raw::geoscript_par_begin(region, seats) }
    }
    pub fn geoscript_par_end() -> bool {
      unsafe { raw::geoscript_par_end() }
    }
    pub fn geoscript_par_wake(seats: u32) {
      unsafe { raw::geoscript_par_wake(seats) }
    }
  }
  use js::*;

  pub fn root(job: &Job) {
    {
      let mut why = HELPER_PANIC.lock().unwrap();
      why.clear();
      why.reserve(HELPER_PANIC_ROOM);
    }
    let region = Region::new();
    let posted = Cell::new(false);
    region.run_root(job, || {
      posted.set(geoscript_par_begin(
        &region as *const Region as *const u8,
        region.demand.load(SeqCst),
      ))
    });
    if posted.get() && geoscript_par_end() {
      panic!("kernel helper: {}", aborted());
    }
    if region.stopped() {
      panic!("parallel region aborted");
    }
  }

  pub fn published(region: &Region) {
    let (demand, inside) = (region.demand.load(SeqCst), region.inside.load(SeqCst));
    if demand > inside {
      geoscript_par_wake(demand - inside);
    }
  }

  /// Failure-path test hook (`scripts/par-faults.ts`), read by helpers before each chunk: 1 panic,
  /// 2 panic in a nested job, 3 stall a nested job's chunk until the region stops, 4 never return,
  /// 5 recurse into the stack canary. All but 3 fire once.
  static FAULT: AtomicU32 = AtomicU32::new(0);

  #[no_mangle]
  pub extern "C" fn geoscript_par_fault(mode: u32) {
    FAULT.store(mode, SeqCst);
  }

  pub fn fault(region: &Region, job: &Job) {
    if !IS_HELPER.get() {
      return;
    }
    // The root job always takes the fresh region's first slot.
    let nested = !std::ptr::addr_eq(job, region.slots[0].job.load(SeqCst));
    let once = |mode| FAULT.compare_exchange(mode, 0, SeqCst, SeqCst).is_ok();
    match FAULT.load(SeqCst) {
      1 if once(1) => panic!("injected helper fault"),
      2 if nested && once(2) => panic!("injected nested helper fault"),
      3 if nested => {
        while !region.stopped() {
          std::hint::spin_loop();
        }
      }
      4 if once(4) => loop {
        std::hint::spin_loop();
      },
      5 if once(5) => dive(CANARY.get() as usize + CANARY_WORDS * 4),
      _ => {}
    }
  }

  #[inline(never)]
  fn dive(stop: usize) {
    let mut pad = [0u8; 1024];
    if std::hint::black_box(&mut pad).as_ptr() as usize > stop {
      dive(stop);
    }
    std::hint::black_box(&pad);
  }

  /// Wasm has no guard pages, so a helper overrunning its stack would silently write into its TLS
  /// and the heap below. Its bottom words hold a canary, checked as the helper leaves a region.
  const CANARY_WORDS: usize = 512;
  const CANARY_WORD: u64 = 0x5afe_57ac_c0de_d00d;
  thread_local! {
    static CANARY: Cell<*mut u64> = const { Cell::new(null_mut()) };
  }

  #[cfg(target_os = "emscripten")]
  fn stack_end() -> usize {
    extern "C" {
      fn emscripten_stack_get_end() -> usize;
    }
    unsafe { emscripten_stack_get_end() }
  }

  /// wasm-bindgen allocates this much stack per thread: `kernelHelper.worker.ts` passes it to
  /// `__wbindgen_start`.
  #[cfg(not(target_os = "emscripten"))]
  const HELPER_STACK: usize = 2 << 20;

  /// Called right below the stack's top, so with this much slack the band is inside the stack.
  #[cfg(not(target_os = "emscripten"))]
  fn stack_end() -> usize {
    let probe = 0u8;
    std::hint::black_box(&probe) as *const u8 as usize - HELPER_STACK + (16 << 10)
  }

  fn canary() -> &'static mut [u64] {
    if CANARY.get().is_null() {
      let band = stack_end().next_multiple_of(8) as *mut u64;
      unsafe { std::slice::from_raw_parts_mut(band, CANARY_WORDS) }.fill(CANARY_WORD);
      CANARY.set(band);
    }
    unsafe { std::slice::from_raw_parts_mut(CANARY.get(), CANARY_WORDS) }
  }

  /// A helper with nothing to do leaves, freeing its core; `published` brings it back.
  #[no_mangle]
  pub unsafe extern "C" fn geoscript_par_helper(region: *const Region) {
    IS_HELPER.set(true);
    let canary = canary();
    let region = &*region;
    REGION.set(region);
    loop {
      let seen = region.events.load(SeqCst);
      if region.closed.load(SeqCst) || region.stopped() {
        break;
      }
      if !region.help() && !region.spin(seen) {
        break;
      }
    }
    REGION.set(std::ptr::null());
    if canary.iter().any(|&w| w != CANARY_WORD) {
      panic!("kernel helper overflowed its stack");
    }
    region.inside.fetch_sub(1, SeqCst);
  }
}

/// For C++ in an Emscripten module this crate is linked into (see `emscripten/par.h`).
#[cfg(target_os = "emscripten")]
mod c_abi {
  use std::ffi::c_void;

  struct Ctx(*mut c_void);
  unsafe impl Sync for Ctx {}

  #[no_mangle]
  pub unsafe extern "C" fn geoscript_par_for(
    n: usize,
    grain: usize,
    body: extern "C" fn(*mut c_void, usize, usize),
    ctx: *mut c_void,
  ) {
    // Helpers keep their message for the owner. Emscripten's stderr goes out line by line and the
    // worker relays the line saying "panicked at", so the owner's is printed as one.
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
      std::panic::set_hook(Box::new(|info| {
        if !super::note_panic(info) {
          eprintln!("{}", info.to_string().replace('\n', " "))
        }
      }))
    });
    let ctx = Ctx(ctx);
    super::par_for(n, grain, |r| {
      let ctx = &ctx;
      body(ctx.0, r.start, r.end)
    })
  }

  /// Sizes this thread's next regions; negative clears. Returns the previous value.
  #[no_mangle]
  pub extern "C" fn geoscript_par_sized(us: f32) -> f32 {
    super::WORK_US
      .replace((us >= 0.).then_some(us))
      .unwrap_or(-1.)
  }
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
mod host {
  pub fn root(job: &super::Job) {
    (job.body)(0..job.n)
  }

  pub fn published(_: &super::Region) {}
}

#[cfg(not(target_arch = "wasm32"))]
mod host {
  use super::*;

  pub fn root(job: &Job) {
    let region = Region::new();
    let helpers = std::thread::available_parallelism().map_or(1, |n| n.get() - 1);
    std::thread::scope(|s| {
      for _ in 0..helpers {
        s.spawn(|| {
          REGION.set(&region);
          region.work_until(|| region.closed.load(SeqCst));
        });
      }
      region.run_root(job, || {});
    });
    if let Some(payload) = region.panic.into_inner().unwrap() {
      std::panic::resume_unwind(payload);
    }
  }

  pub fn published(_: &Region) {}
}

/// While alive, regions this thread opens are sized for about `us` microseconds of
/// single-threaded work each. A rough figure is fine: it only sets how many helpers are worth
/// involving.
pub fn sized(us: f32) -> Sized {
  Sized(WORK_US.replace(Some(us)))
}

pub struct Sized(Option<f32>);

impl Drop for Sized {
  fn drop(&mut self) {
    WORK_US.set(self.0);
  }
}

fn helpers_worth(unsized_: u32) -> u32 {
  WORK_US
    .get()
    .map_or(unsized_, |us| (us / HELPER_COST_US).sqrt() as u32)
}

/// Calls `body` over disjoint subranges of `0..n`, at most `grain` items each, covering it once.
pub fn par_for(n: usize, grain: usize, body: impl Fn(Range<usize>) + Sync) {
  let grain = grain.max(1);
  let nested = !REGION.get().is_null();
  if n <= grain || INLINE.get() || (!nested && helpers_worth(UNSIZED_HELPERS) == 0) {
    return body(0..n);
  }
  let job = Job {
    wanted: AtomicU32::new((n.div_ceil(grain) - 1) as u32),
    next: AtomicUsize::new(0),
    n,
    grain,
    body: &body,
  };
  match unsafe { REGION.get().as_ref() } {
    None => host::root(&job),
    Some(region) => {
      if !region.run(&job, || host::published(region)) {
        panic!("parallel region aborted: {}", aborted());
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

/// Runs `f` with the regions it opens forced inline: for comparing against the parallel result, or
/// for work already spread across threads one level up.
pub fn serially<T>(f: impl FnOnce() -> T) -> T {
  struct Restore(bool);
  impl Drop for Restore {
    fn drop(&mut self) {
      INLINE.set(self.0);
    }
  }
  let _restore = Restore(INLINE.replace(true));
  f()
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

/// Fills the empty `out` (capacity for `w * h` already reserved) with `h` rows, each handed to
/// `f(y, row)` zeroed. Zeroing band by band keeps that pass parallel and its rows in cache.
pub fn par_rows_into(out: &mut Vec<f32>, w: usize, h: usize, f: impl Fn(usize, &mut [f32]) + Sync) {
  assert!(out.is_empty() && out.capacity() >= w * h);
  let (slots, band) = (Out(out.as_mut_ptr()), TEXEL_GRAIN.div_ceil(w));
  par_for(h.div_ceil(band), 1, |r| {
    let slots = &slots;
    for y in r.start * band..(r.end * band).min(h) {
      let row = unsafe {
        slots.0.add(y * w).write_bytes(0, w);
        std::slice::from_raw_parts_mut(slots.0.add(y * w), w)
      };
      f(y, row)
    }
  });
  unsafe { out.set_len(w * h) };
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

/// Hands out equal-length `planes` together in consecutive `len`-sized pieces (the last may be
/// short), with the index the piece starts at.
pub fn par_plane_chunks(
  planes: &mut [Vec<f32>],
  len: usize,
  f: impl Fn(usize, &mut [&mut [f32]]) + Sync,
) {
  let n = planes.first().map_or(0, Vec::len);
  assert!(planes.iter().all(|p| p.len() == n));
  let slots: Vec<Out<f32>> = planes.iter_mut().map(|p| Out(p.as_mut_ptr())).collect();
  par_for(n.div_ceil(len), 1, |r| {
    // No allocation per piece for the usual few planes: every helper would meet at the allocator.
    let (mut few, mut many): ([&mut [f32]; 8], Vec<&mut [f32]>) = Default::default();
    for start in r.map(|c| c * len) {
      let part = |slot: &Out<f32>| unsafe {
        std::slice::from_raw_parts_mut(slot.0.add(start), len.min(n - start))
      };
      if slots.len() <= few.len() {
        for (o, slot) in few.iter_mut().zip(&slots) {
          *o = part(slot);
        }
        f(start, &mut few[..slots.len()])
      } else {
        many.clear();
        many.extend(slots.iter().map(part));
        f(start, &mut many)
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

/// Appends `f(i)` for `i` in `0..n` to the empty `out`, whose capacity is already reserved.
pub fn par_extend<T: Send>(
  out: &mut Vec<T>,
  n: usize,
  grain: usize,
  f: impl Fn(usize) -> T + Sync,
) {
  assert!(out.is_empty() && out.capacity() >= n);
  let slots = Out(out.as_mut_ptr());
  par_for(n, grain, |r| {
    let slots = &slots;
    for i in r {
      unsafe { slots.0.add(i).write(f(i)) }
    }
  });
  unsafe { out.set_len(n) };
}

/// `(0..n).map(f).collect()`, in index order.
pub fn par_map<T: Send>(n: usize, grain: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
  let mut out = Vec::with_capacity(n);
  par_extend(&mut out, n, grain, f);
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
  fn body_panic_reaches_the_caller() {
    let short = AtomicBool::new(false);
    let caught = std::panic::catch_unwind(|| {
      par_for(1 << 16, 64, |r| {
        let hits = AtomicUsize::new(0);
        par_for(r.len(), 4, |inner| {
          assert!(!inner.contains(&7) || r.start != 40_000, "boom");
          hits.fetch_add(inner.len(), SeqCst);
        });
        short.fetch_or(hits.into_inner() < r.len(), SeqCst);
      })
    });
    assert_eq!(*caught.unwrap_err().downcast::<&str>().unwrap(), "boom");
    assert!(!short.into_inner(), "a stopped par_for returned normally");
    assert_eq!(par_map(100, 3, |i| i), (0..100).collect::<Vec<_>>());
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
