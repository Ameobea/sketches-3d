// C entry points of the `par` crate when it's linked into an Emscripten module.
#pragma once
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

// Calls body(ctx, lo, hi) over disjoint subranges of [0, n) of at most `grain` items, possibly
// on other threads. `body` must not throw or call into JS.
void geoscript_par_for(size_t n, size_t grain, void (*body)(void*, size_t, size_t), void* ctx);
// Estimated single-threaded microseconds of this thread's next regions (negative: unknown);
// returns the previous value.
float geoscript_par_sized(float us);

#ifdef __cplusplus
}
#endif
