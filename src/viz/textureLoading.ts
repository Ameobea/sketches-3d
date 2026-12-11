import * as Comlink from 'comlink';
import * as THREE from 'three';

import { getDefaultAnisotropy, getDefaultMagFilter } from './conf';
import { getTextureMeanColor } from './shaders/meanTextureColor';
import { getNormalGenWorkers, getTextureCrossfadeWorkers } from './workerPool';

const defaultMagFilter = () =>
  getDefaultMagFilter() === 'linear' ? THREE.LinearFilter : THREE.NearestFilter;
const defaultMinFilter = () =>
  getDefaultMagFilter() === 'linear' ? THREE.LinearMipMapLinearFilter : THREE.NearestMipMapLinearFilter;

// three >= r170 builds a mip chain whenever `generateMipmaps` is set, even if `minFilter` never samples it.
const minFilterUsesMips = (f: THREE.TextureFilter) => f !== THREE.NearestFilter && f !== THREE.LinearFilter;

/**
 * Frees an uploaded texture's CPU-side pixels. It can't be re-uploaded (`needsUpdate`, context
 * restore) afterwards, so only for static textures that die with the renderer. Fits `onUpdate`.
 */
export const releaseTextureSource = (tex: THREE.Texture) => {
  const img = tex.image as ImageBitmap | HTMLCanvasElement | { data: ArrayBufferView | null };
  if (img instanceof ImageBitmap) {
    // <1 ms at 4k; materials built later may still need it
    getTextureMeanColor(tex);
    img.close();
  } else if (img instanceof HTMLCanvasElement) {
    img.width = img.height = 0;
  } else if ('data' in img) {
    img.data = null;
  }
};

export interface TextureArgs {
  mapping?: THREE.Mapping | undefined;
  wrapS?: THREE.Wrapping | undefined;
  wrapT?: THREE.Wrapping | undefined;
  magFilter?: THREE.MagnificationTextureFilter | undefined;
  minFilter?: THREE.TextureFilter | undefined;
  format?: THREE.PixelFormat | undefined;
  type?: THREE.TextureDataType | undefined;
  anisotropy?: number | undefined;
  colorSpace?: THREE.ColorSpace | undefined;
  name?: string | undefined;
  generateMipmaps?: boolean | undefined;
}

/**
 * Fetches and decodes the image at the given URL, decodes it into RGBA bytes, and returns it.
 */
export const loadRawTexture = async (url: string): Promise<ImageBitmap> => {
  const imgBitmap = await fetch(url)
    .then(r => r.blob())
    .then(b => createImageBitmap(b));
  return imgBitmap;
};

export const loadTexture = (
  loader: THREE.ImageBitmapLoader,
  url: string,
  {
    mapping = THREE.UVMapping,
    wrapS = THREE.RepeatWrapping,
    wrapT = THREE.RepeatWrapping,
    magFilter = defaultMagFilter(),
    minFilter = defaultMinFilter(),
    format,
    type,
    anisotropy = getDefaultAnisotropy(),
    colorSpace = THREE.NoColorSpace,
    name = '',
    generateMipmaps = true,
  }: TextureArgs = {}
) =>
  new Promise<THREE.Texture>((resolve, reject) =>
    loader.load(
      url,
      imageBitmap => {
        const texture = new THREE.Texture(
          imageBitmap as any,
          mapping,
          wrapS,
          wrapT,
          magFilter,
          minFilter,
          format,
          type,
          anisotropy,
          colorSpace
        );
        texture.name = name || url;
        texture.generateMipmaps = generateMipmaps && minFilterUsesMips(minFilter);
        texture.needsUpdate = true;
        resolve(texture);
      },
      undefined,
      reject
    )
  );

export const loadNamedTextures = async <
  T extends { [key: string]: string | [string] | [string, Partial<TextureArgs> | undefined] },
>(
  loader: THREE.ImageBitmapLoader,
  textureMap: T
): Promise<Record<keyof typeof textureMap, THREE.Texture>> => {
  const textureKeys = Object.keys(textureMap) as Array<keyof typeof textureMap>;

  const loadedTextures = await Promise.all(
    textureKeys.map(key => {
      const args = textureMap[key];
      if (typeof args === 'string') {
        return loadTexture(loader, args);
      }

      return loadTexture(loader, args[0], args[1]);
    })
  );

  const result: Partial<Record<keyof typeof textureMap, THREE.Texture>> = {};
  textureKeys.forEach((key, index) => {
    result[key] = loadedTextures[index];
  });

  return result as Record<keyof typeof textureMap, THREE.Texture>;
};

export interface SceneEnvironment {
  envMap: THREE.Texture;
  /** Source equirect texture, suitable for `scene.background`. */
  background: THREE.Texture;
}

/** Loads an equirectangular image and PMREM-prefilters it for IBL. */
export const loadEnvironment = async (
  renderer: THREE.WebGLRenderer,
  loader: THREE.ImageBitmapLoader,
  url: string
): Promise<SceneEnvironment> => {
  const equirect = await loadTexture(loader, url, {
    mapping: THREE.EquirectangularReflectionMapping,
    colorSpace: THREE.SRGBColorSpace,
    wrapS: THREE.RepeatWrapping,
    wrapT: THREE.ClampToEdgeWrapping,
    magFilter: THREE.LinearFilter,
    minFilter: THREE.LinearMipMapLinearFilter,
  });
  return { envMap: pmremPrefilter(renderer, equirect), background: equirect };
};

/** Procedural sky-gradient environment (ground → horizon → sky), PMREM-prefiltered. */
export const generateGradientEnvironment = (
  renderer: THREE.WebGLRenderer,
  opts: {
    skyColor: THREE.ColorRepresentation;
    horizonColor: THREE.ColorRepresentation;
    groundColor: THREE.ColorRepresentation;
  }
): SceneEnvironment => {
  const sky = new THREE.Color(opts.skyColor);
  const horizon = new THREE.Color(opts.horizonColor);
  const ground = new THREE.Color(opts.groundColor);

  const width = 256;
  const height = 128;
  const data = new Uint16Array(width * height * 4);
  const tmp = new THREE.Color();
  const alpha = THREE.DataUtils.toHalfFloat(1);
  for (let y = 0; y < height; y += 1) {
    const v = (y + 0.5) / height;
    if (v >= 0.5) {
      tmp.copy(horizon).lerp(sky, (v - 0.5) * 2);
    } else {
      tmp.copy(ground).lerp(horizon, v * 2);
    }
    const rowOff = y * width * 4;
    data[rowOff] = THREE.DataUtils.toHalfFloat(tmp.r);
    data[rowOff + 1] = THREE.DataUtils.toHalfFloat(tmp.g);
    data[rowOff + 2] = THREE.DataUtils.toHalfFloat(tmp.b);
    data[rowOff + 3] = alpha;
    for (let filled = 1; filled < width;) {
      const n = Math.min(filled, width - filled);
      data.copyWithin(rowOff + filled * 4, rowOff, rowOff + n * 4);
      filled += n;
    }
  }

  const equirect = new THREE.DataTexture(data, width, height, THREE.RGBAFormat, THREE.HalfFloatType);
  equirect.mapping = THREE.EquirectangularReflectionMapping;
  // THREE.Color already converted the hex colors from sRGB to linear.
  equirect.colorSpace = THREE.LinearSRGBColorSpace;
  equirect.magFilter = THREE.LinearFilter;
  equirect.minFilter = THREE.LinearFilter;
  equirect.wrapS = THREE.RepeatWrapping;
  equirect.wrapT = THREE.ClampToEdgeWrapping;
  equirect.needsUpdate = true;

  return { envMap: pmremPrefilter(renderer, equirect), background: equirect };
};

const pmremPrefilter = (renderer: THREE.WebGLRenderer, equirect: THREE.Texture): THREE.Texture => {
  const pmrem = new THREE.PMREMGenerator(renderer);
  pmrem.compileEquirectangularShader();
  // Dispose only the generator; the render target must outlive the returned texture.
  const target = pmrem.fromEquirectangular(equirect);
  pmrem.dispose();
  return target.texture;
};

export const generateNormalMapFromTexture = async (
  texture: THREE.Texture,
  {
    mapping = THREE.UVMapping,
    wrapS = THREE.RepeatWrapping,
    wrapT = THREE.RepeatWrapping,
    magFilter = defaultMagFilter(),
    minFilter = defaultMinFilter(),
    format = THREE.RGBAFormat,
    type = THREE.UnsignedByteType,
    anisotropy = getDefaultAnisotropy(),
  }: TextureArgs = {},
  packNormalGBA = false
): Promise<THREE.Texture> => {
  const source = await (() => {
    if (texture.image instanceof ImageBitmap) {
      return texture.image;
    } else if (texture.image instanceof HTMLCanvasElement) {
      // convert to ImageBitmap
      return createImageBitmap(texture.image);
    } else {
      throw new Error('Expected texture to be an ImageBitmap');
    }
  })();

  const canvas = document.createElement('canvas');
  canvas.width = source.width;
  canvas.height = source.height;
  const ctx = canvas.getContext('2d')!;
  ctx.drawImage(source, 0, 0);
  const imageData = ctx.getImageData(0, 0, source.width, source.height);

  const workerPool = await getNormalGenWorkers();
  const normalMapBytes = await workerPool.submitWork(worker =>
    worker.genNormalMap(
      packNormalGBA,
      Comlink.transfer(new Uint8Array(imageData.data.buffer), [imageData.data.buffer]),
      imageData.height,
      imageData.width
    )
  );

  const normalMapImageData = new ImageData(
    new Uint8ClampedArray(normalMapBytes.buffer),
    source.width,
    source.height
  );
  ctx.putImageData(normalMapImageData, 0, 0);
  const normalMapTexture = new THREE.Texture(
    canvas,
    mapping,
    wrapS,
    wrapT,
    magFilter,
    minFilter,
    format,
    type,
    anisotropy
  );
  normalMapTexture.generateMipmaps = minFilterUsesMips(minFilter);
  normalMapTexture.needsUpdate = true;
  return normalMapTexture;
};

export const genCrossfadedTexture = async (
  textures: ImageBitmap[],
  threshold: number,
  {
    mapping = THREE.UVMapping,
    wrapS = THREE.RepeatWrapping,
    wrapT = THREE.RepeatWrapping,
    magFilter = defaultMagFilter(),
    minFilter = defaultMinFilter(),
    format = THREE.RGBAFormat,
    type = THREE.UnsignedByteType,
    anisotropy = getDefaultAnisotropy(),
  }: TextureArgs = {}
): Promise<THREE.Texture> => {
  const workersP = getTextureCrossfadeWorkers();
  const canvas = document.createElement('canvas');
  const ctx = canvas.getContext('2d')!;

  const textureData = textures.map(source => {
    canvas.width = source.width;
    canvas.height = source.height;
    ctx.drawImage(source, 0, 0);
    const imageData = ctx.getImageData(0, 0, source.width, source.height);
    return new Uint8Array(imageData.data.buffer);
  });

  const workerPool = await workersP;
  const crossfadedTextureBytes: Uint8Array<ArrayBuffer> = await workerPool.submitWork(worker =>
    worker.genCrossfadedTexture(textureData, canvas.width, threshold)
  );
  if (
    crossfadedTextureBytes.length !==
    canvas.width * textures.length * canvas.height * textures.length * 4
  ) {
    throw new Error(
      `Unexpected length of crossfaded texture, expected ${
        canvas.width * textures.length * canvas.height * textures.length * 4
      }, got ${crossfadedTextureBytes.length}`
    );
  }
  const crossfadedTextureImageData = new ImageData(
    new Uint8ClampedArray(crossfadedTextureBytes.buffer),
    canvas.width * textures.length,
    canvas.height * textures.length
  );

  canvas.width = crossfadedTextureImageData.width;
  canvas.height = crossfadedTextureImageData.height;
  ctx.putImageData(crossfadedTextureImageData, 0, 0);
  const crossfadedTexture = new THREE.Texture(
    canvas,
    mapping,
    wrapS,
    wrapT,
    magFilter,
    minFilter,
    format,
    type,
    anisotropy
  );
  crossfadedTexture.generateMipmaps = minFilterUsesMips(minFilter);
  crossfadedTexture.needsUpdate = true;
  return crossfadedTexture;
};
