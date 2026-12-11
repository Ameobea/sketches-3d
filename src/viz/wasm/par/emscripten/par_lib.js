// Host side of the `par` crate in an Emscripten module. `Module.parHost` is supplied by whoever
// instantiates the module: { begin(region), end(), wake(), helpers }; without it regions run on
// the calling thread alone.
addToLibrary({
  geoscript_par_begin__deps: ['par_helper_pool', '$parHelperExports'],
  geoscript_par_begin: region => {
    const host = Module['parHost'];
    if (!host) return false;
    _par_helper_pool(host.helpers);
    return host.begin(region);
  },
  geoscript_par_end: () => {
    const trapped = Module['parHost'].end();
    // A helper instance may have grown the memory, which this glue's views can't see.
    if (HEAP8.buffer != wasmMemory.buffer) updateMemoryViews();
    return trapped;
  },
  geoscript_par_wake: () => Module['parHost']?.wake(),
  // libc's bookkeeping for a wasm worker without the Worker.
  _emscripten_create_wasm_worker__deps: ['par_note_helper'],
  _emscripten_create_wasm_worker: (id, lo, size, thread) => {
    _par_note_helper(id, lo, size, thread);
    return true;
  },
  // What a helper instance calls, for the instantiator to find their (minified) export names.
  $parHelperExports__deps: [
    '_emscripten_wasm_worker_initialize',
    '__set_thread_state',
    'par_helper_pool',
    'geoscript_par_helper',
  ],
  $parHelperExports__postset: 'Module["parHelperExports"] = parHelperExports;',
  $parHelperExports: () => ({
    init: __emscripten_wasm_worker_initialize,
    thread: ___set_thread_state,
    enter: _geoscript_par_helper,
    pool: _par_helper_pool(0),
  }),
});
