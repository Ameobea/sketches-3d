// Thread state for kernel helpers: other instances of this module over the same memory, made by
// workers Emscripten doesn't know about. libc still needs a `struct pthread`, stack and TLS block
// for each, which `emscripten_malloc_wasm_worker` allocates; `par_lib.js` keeps it from spawning
// a Worker and reports what it allocated here, for a helper to claim.
#include <emscripten.h>
#include <emscripten/wasm_worker.h>
#include <stdatomic.h>
#include <stdint.h>

#define MAX_HELPERS 64
// Unchecked: an overflow corrupts the helper's own thread state.
#define HELPER_STACK (4 << 20)

// Layout read by `kernelHelper.worker.ts`.
static struct {
  _Atomic uint32_t count, next;
  struct {
    uint32_t id, lo, size, thread;
  } helper[MAX_HELPERS];
} pool;

EMSCRIPTEN_KEEPALIVE void par_note_helper(uint32_t id, uint32_t lo, uint32_t size, uint32_t thread) {
  pool.helper[pool.count].id = id;
  pool.helper[pool.count].lo = lo;
  pool.helper[pool.count].size = size;
  pool.helper[pool.count].thread = thread;
}

// Owner only. Grows the pool to `want` helpers and returns it.
EMSCRIPTEN_KEEPALIVE void* par_helper_pool(uint32_t want) {
  if (want > MAX_HELPERS) want = MAX_HELPERS;
  while (pool.count < want) {
    emscripten_malloc_wasm_worker(HELPER_STACK);
    pool.count++;
  }
  return &pool;
}
