/**
 * Emscripten module options that instantiate from a streamed compile. Passing `wasmBinary`
 * instead pins the fetched bytes on the module object for the life of the instance.
 */
export const compileForEmscripten = async (url: string) => {
  const module = await WebAssembly.compileStreaming(fetch(url));
  return {
    instantiateWasm: (
      imports: WebAssembly.Imports,
      done: (instance: WebAssembly.Instance, module: WebAssembly.Module) => void
    ) => {
      done(new WebAssembly.Instance(module, imports), module);
      return {};
    },
  };
};
