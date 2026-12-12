// Host side of the `par` crate in an Emscripten module. `Module.parHost` is supplied by whoever
// instantiates the module: { begin(region, seats), end(), wake(seats), helpers }; without it
// regions run on the calling thread alone.
addToLibrary({
  geoscript_par_begin__deps: ['par_helper_pool', '$parHelperExports'],
  geoscript_par_begin: (region, seats) => {
    const host = Module['parHost'];
    if (!host) return false;
    _par_helper_pool(host.helpers);
    return host.begin(region, seats);
  },
  geoscript_par_end: () => {
    const trapped = Module['parHost'].end();
    // A helper instance may have grown the memory, which this glue's views can't see.
    if (HEAP8.buffer != wasmMemory.buffer) updateMemoryViews();
    return trapped;
  },
  geoscript_par_wake: seats => Module['parHost']?.wake(seats),
  // libc's bookkeeping for a wasm worker without the Worker.
  _emscripten_create_wasm_worker__deps: ['par_note_helper'],
  _emscripten_create_wasm_worker: (id, lo, size, thread) => {
    _par_note_helper(id, lo, size, thread);
    return true;
  },
  // What a helper instance calls, and the imports it can serve, for the instantiator to find
  // their (minified) names by identity: a bundler may rename the functions themselves.
  $parHelperExports__deps: [
    '_emscripten_wasm_worker_initialize',
    '__set_thread_state',
    'par_helper_pool',
    'geoscript_par_helper',
    'emscripten_resize_heap',
    'emscripten_get_now',
    'emscripten_date_now',
    'geoscript_par_wake',
    'geoscript_par_fault',
  ],
  $parHelperExports__postset: 'Module["parHelperExports"] = parHelperExports;',
  $parHelperExports: () => ({
    init: __emscripten_wasm_worker_initialize,
    thread: ___set_thread_state,
    enter: _geoscript_par_helper,
    pool: _par_helper_pool(0),
    fault: _geoscript_par_fault,
    imports: {
      emscripten_resize_heap: _emscripten_resize_heap,
      emscripten_get_now: _emscripten_get_now,
      emscripten_date_now: _emscripten_date_now,
      geoscript_par_wake: _geoscript_par_wake,
    },
  }),
});
