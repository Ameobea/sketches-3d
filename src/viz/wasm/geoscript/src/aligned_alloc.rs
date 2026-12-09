//! Cache-line-aligning global allocator, for wasm only.
//!
//! wasm has no mmap tier: dlmalloc serves every allocation from the single linear memory with
//! an 8-byte header, so two large buffers' relative alignment is whatever the allocation order
//! happens to produce. When a SIMD loop streams between two buffers whose 16-byte phases
//! differ, their vector accesses split cache lines on interleaved iterations. Measured cost on
//! Zen 4: up to 2.3x on a synthetic kernel, 10-19% on unmodified `ndarray` / `image` /
//! `rustfft`. Native is unaffected because glibc mmaps anything over 128 KB, so large buffers
//! are always page-aligned relative to each other -- hence the `wasm32` gate.
//!
//! Big blocks are over-allocated by one line and aligned inside the block rather than through
//! the allocator's aligned path: dlmalloc's memalign over-requests, so a freed N-byte hole
//! can't serve the next aligned N-byte request (measured: +30% heap on a rerun), and its
//! `realloc` always copies over-aligned blocks.
//!
//! Investigation and reproduction: `docs/wasm-perf-investigation-log.md`, `bench/wasm-alignment/`.

use std::alloc::{GlobalAlloc, Layout, System};

const LINE: usize = 64;
/// Below this the padding costs more than the cacheline effect can repay.
const BIG: usize = 4096;

pub struct CacheAligned;

#[inline(always)]
fn is_big(l: Layout) -> bool {
  l.size() >= BIG && l.align() < LINE
}

#[inline(always)]
unsafe fn padded(size: usize) -> Layout {
  Layout::from_size_align_unchecked(size + LINE, align_of::<usize>())
}

/// Marks and returns the aligned pointer inside `base`'s block: its distance from `base`, stored
/// just below it. `base` is word-aligned, so that distance is in `[size_of::<usize>(), LINE]`.
#[inline(always)]
unsafe fn place(base: *mut u8) -> *mut u8 {
  if base.is_null() {
    return base;
  }
  let off = LINE - (base as usize & (LINE - 1));
  let p = base.add(off);
  p.sub(1).write(off as u8);
  p
}

#[inline(always)]
unsafe fn offset(p: *mut u8) -> usize {
  p.sub(1).read() as usize
}

unsafe impl GlobalAlloc for CacheAligned {
  #[inline]
  unsafe fn alloc(&self, l: Layout) -> *mut u8 {
    if is_big(l) {
      place(System.alloc(padded(l.size())))
    } else {
      System.alloc(l)
    }
  }

  #[inline]
  unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
    if is_big(l) {
      place(System.alloc_zeroed(padded(l.size())))
    } else {
      System.alloc_zeroed(l)
    }
  }

  #[inline]
  unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
    if is_big(l) {
      System.dealloc(p.sub(offset(p)), padded(l.size()))
    } else {
      System.dealloc(p, l)
    }
  }

  #[inline]
  unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
    let new = Layout::from_size_align_unchecked(new_size, l.align());
    match (is_big(l), is_big(new)) {
      (false, false) => System.realloc(p, l, new_size),
      (true, true) => {
        let off = offset(p);
        let base = System.realloc(p.sub(off), padded(l.size()), new_size + LINE);
        if base.is_null() {
          return base;
        }
        // a moved block can land on a different phase, leaving the data short of its slot
        let data = base.add(off);
        let slot = base.add(LINE - (base as usize & (LINE - 1)));
        if data != slot {
          std::ptr::copy(data, slot, l.size().min(new_size));
        }
        let np = place(base);
        np
      }
      // crossed the threshold, so the block changes shape: allocate, copy, free
      _ => {
        let np = self.alloc(new);
        if !np.is_null() {
          std::ptr::copy_nonoverlapping(p, np, l.size().min(new_size));
          self.dealloc(p, l);
        }
        np
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn big_blocks_stay_aligned_and_intact_across_realloc() {
    let a = CacheAligned;
    unsafe {
      let fill = |p: *mut u8, n: usize| (0..n).for_each(|i| p.add(i).write(i as u8));
      let check = |p: *mut u8, n: usize| (0..n).all(|i| p.add(i).read() == i as u8);
      // others interleaved so reallocs have to move
      let mut live = Vec::new();
      for round in 0..64usize {
        let mut size = 100 + round * 37;
        let mut l = Layout::from_size_align(size, 4).unwrap();
        let mut p = a.alloc(l);
        fill(p, size);
        for next in [
          BIG - 1,
          BIG,
          BIG * 3 + round,
          BIG * 40 + 1,
          BIG + 7,
          64,
          BIG * 2,
        ] {
          live.push(a.alloc_zeroed(Layout::from_size_align(BIG + round, 8).unwrap()));
          p = a.realloc(p, l, next);
          assert!(check(p, size.min(next)));
          assert!(next < BIG || p as usize % LINE == 0);
          size = next;
          l = Layout::from_size_align(size, 4).unwrap();
          fill(p, size);
        }
        a.dealloc(p, l);
      }
      for (i, p) in live.into_iter().enumerate() {
        assert!(p as usize % LINE == 0 && p.read() == 0);
        a.dealloc(p, Layout::from_size_align(BIG + i / 7, 8).unwrap());
      }
    }
  }
}
