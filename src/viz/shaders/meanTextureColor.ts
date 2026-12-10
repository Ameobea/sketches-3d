import * as THREE from 'three';

const MAX_DIM = 128;

const SRGB_LUT = new Float32Array(256);
for (let i = 0; i < 256; i++) {
  const c = i / 255;
  SRGB_LUT[i] = c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
}

const readPixels = (
  tex: THREE.Texture
): { data: ArrayLike<number>; pixelCount: number; channels: number } => {
  const img = tex.image as any;
  if (img.data && typeof img.width === 'number') {
    const channels =
      tex.format === THREE.RedFormat || tex.format === THREE.RedIntegerFormat
        ? 1
        : tex.format === THREE.RGFormat
          ? 2
          : 4;
    return { data: img.data, pixelCount: img.width * img.height * (img.depth ?? 1), channels };
  }

  const scale = Math.min(1, MAX_DIM / Math.max(img.width, img.height));
  const w = Math.max(1, Math.round(img.width * scale));
  const h = Math.max(1, Math.round(img.height * scale));
  const canvas = new OffscreenCanvas(w, h);
  const ctx = canvas.getContext('2d', { willReadFrequently: true })!;
  ctx.drawImage(img, 0, 0, w, h);
  return { data: ctx.getImageData(0, 0, w, h).data, pixelCount: w * h, channels: 4 };
};

const computeMeanColor = (tex: THREE.Texture, out: THREE.Vector4): THREE.Vector4 => {
  const { data, pixelCount, channels: c } = readPixels(tex);
  const srgb = tex.colorSpace === THREE.SRGBColorSpace;
  const norm = tex.type === THREE.FloatType || tex.type === THREE.HalfFloatType ? 1 : 1 / 255;
  const sum = [0, 0, 0, 0];
  for (let i = 0; i < pixelCount * c; i += c) {
    for (let k = 0; k < c; k++) {
      sum[k] += srgb && k < 3 ? SRGB_LUT[data[i + k]] : data[i + k] * norm;
    }
  }
  const inv = 1 / pixelCount;
  return c === 1
    ? out.set(sum[0] * inv, 0, 0, 1)
    : out.set(sum[0] * inv, sum[1] * inv, sum[2] * inv, c === 4 ? sum[3] * inv : 1);
};

/**
 * Mean color of a texture as the GPU would return it from its coarsest mip: linear for sRGB
 * textures, raw values otherwise, `(r, 0, 0, 1)` for red-format textures. Cached on
 * `tex.userData.meanColor`; the returned vector is shared by every material uniform using it,
 * so textures whose pixels change in place must call `refreshTextureMeanColor`.
 */
export const getTextureMeanColor = (tex: THREE.Texture): THREE.Vector4 =>
  (tex.userData.meanColor ??= computeMeanColor(tex, new THREE.Vector4()));

export const refreshTextureMeanColor = (tex: THREE.Texture) => {
  if (tex.userData.meanColor) {
    computeMeanColor(tex, tex.userData.meanColor);
  }
};
