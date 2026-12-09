// Host-side decode for the `load_image` geoscript builtin: data URIs are decoded with
// `createImageBitmap` (no color management, un-premultiplied) and cached by URI, reached
// from wasm via the `image_data` async dep.

interface Decoded {
  width: number;
  height: number;
  rgba: Uint8ClampedArray;
  /** Last run that loaded or read it; that run's images are never evicted, or its retries could
   *  keep evicting each other. */
  run: number;
}

// Map order is recency order. An evicted image is just decoded again through the async-dep retry.
const Loaded = new Map<string, Decoded>();
const MAX_LOADED_BYTES = 128 * 1024 * 1024;
let loadedBytes = 0;
let run = 0;

export const imageDataBeginRun = () => {
  run += 1;
};

const sizeOf = (uri: string, e: Decoded) => e.rgba.byteLength + uri.length;

const remember = (uri: string, entry: Decoded) => {
  Loaded.set(uri, entry);
  loadedBytes += sizeOf(uri, entry);
  for (const [key, old] of Loaded) {
    if (loadedBytes <= MAX_LOADED_BYTES) {
      break;
    }
    if (old.run !== run) {
      Loaded.delete(key);
      loadedBytes -= sizeOf(key, old);
    }
  }
};

const touch = (uri: string) => {
  const entry = Loaded.get(uri)!;
  entry.run = run;
  Loaded.delete(uri);
  Loaded.set(uri, entry);
  return entry;
};
const Pending = new Map<string, Promise<void>>();

const loadOne = (uri: string): Promise<void> => {
  if (Loaded.has(uri)) {
    return Promise.resolve();
  }
  let p = Pending.get(uri);
  if (!p) {
    p = fetch(uri)
      .then(r => r.blob())
      .then(blob =>
        // Chrome rejects some PNGs (e.g. grayscale) when colorSpaceConversion is 'none'
        createImageBitmap(blob, { premultiplyAlpha: 'none', colorSpaceConversion: 'none' }).catch(() =>
          createImageBitmap(blob)
        )
      )
      .then(bmp => {
        const canvas = new OffscreenCanvas(bmp.width, bmp.height);
        const ctx = canvas.getContext('2d')!;
        // Row 0 = image bottom: geoscript textures are y-up (uv.y = 0 at row 0, as on a mesh).
        ctx.translate(0, bmp.height);
        ctx.scale(1, -1);
        ctx.drawImage(bmp, 0, 0);
        const img = ctx.getImageData(0, 0, bmp.width, bmp.height);
        remember(uri, { width: bmp.width, height: bmp.height, rgba: img.data, run });
        bmp.close();
      })
      .finally(() => {
        Pending.delete(uri);
      });
    Pending.set(uri, p);
  }
  return p;
};

export const initImageData = (uris?: string[]): Promise<void> =>
  Promise.all((uris ?? []).map(loadOne)).then(() => {});

export const image_data_is_loaded = (uri: string): boolean => Loaded.has(uri);
export const image_data_get_dims = (uri: string): Uint32Array => {
  const e = touch(uri);
  return new Uint32Array([e.width, e.height]);
};
// wasm-bindgen copies this into wasm memory, so a view is enough.
export const image_data_get_rgba = (uri: string): Uint8Array => {
  const { rgba } = Loaded.get(uri)!;
  return new Uint8Array(rgba.buffer, rgba.byteOffset, rgba.byteLength);
};
