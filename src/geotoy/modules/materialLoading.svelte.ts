import type * as THREE from 'three';
import { DataTexture } from 'three';
import { getMultipleTextures, type TextureDescriptor, type TextureID } from 'src/geoscript/geotoyAPIClient';
import { LoadedTextures, loadLibraryTexture, type MaterialDef } from 'src/geoscript/materials';
import { Textures } from 'src/geotoy/panels/materialEditor/state.svelte';
import { TEXTURE_SLOTS } from 'src/viz/materials/schema';

let fallbackTex: THREE.Texture | null = null;
const getFallbackTexture = (): THREE.Texture => {
  if (!fallbackTex) {
    fallbackTex = new DataTexture(new Uint8Array([255, 0, 255, 255]), 1, 1);
    fallbackTex.needsUpdate = true;
  }
  return fallbackTex;
};

/** Descriptors the page's server load already fetched, consumed in place of an API round trip. */
const primed = new Map<TextureID, TextureDescriptor>();
export const primeTextureDescriptors = (descs: TextureDescriptor[]) => {
  for (const d of descs) primed.set(d.id, d);
};

export const fetchAndSetTextures = async (loader: THREE.ImageBitmapLoader, textureIDs: TextureID[]) => {
  const missingTextureIDs = textureIDs.filter(id => !LoadedTextures.has(id));
  if (missingTextureIDs.length === 0) {
    return;
  }

  const resolvers: Map<TextureID, (tex: THREE.Texture) => void> = new Map();
  for (const id of missingTextureIDs) {
    const p = new Promise<THREE.Texture>(resolve => {
      resolvers.set(id, resolve);
    });
    LoadedTextures.set(id, p);
  }

  const adminToken = new URLSearchParams(window.location.search).get('admin_token') ?? undefined;
  try {
    const unprimed = missingTextureIDs.filter(id => !primed.has(id));
    const textures = [
      ...missingTextureIDs.flatMap(id => primed.get(id) ?? []),
      ...(unprimed.length ? await getMultipleTextures(unprimed, undefined, adminToken) : []),
    ];
    for (const id of missingTextureIDs) primed.delete(id);
    const allTextures = { ...Textures.textures };
    for (const tex of textures) {
      allTextures[tex.id] = tex;
      const resolver = resolvers.get(tex.id);
      if (resolver) {
        resolvers.delete(tex.id);
        const threeTexP = loadLibraryTexture(loader, tex.url);
        LoadedTextures.set(tex.id, threeTexP);
        threeTexP.then(threeTex => {
          resolver(threeTex);
          LoadedTextures.set(tex.id, threeTex);
        });
      }
    }
    Textures.textures = { ...Textures.textures, ...allTextures };
  } finally {
    // Ids the API didn't return (deleted textures, failed fetch) would otherwise strand
    // forever-pending placeholders — meshes stuck on HiddenMat and headless runs hanging
    // to timeout. Settle the placeholder for builds that already captured it, drop it
    // from the cache (enables retry), and surface the failure.
    for (const [id, resolve] of resolvers) {
      resolve(getFallbackTexture());
      LoadedTextures.delete(id);
      console.error(`Texture ${id} could not be fetched; referencing materials will lack it`);
    }
  }
};

export const referencedTextureIDsForDef = (mat: MaterialDef): TextureID[] => {
  if (mat.type !== 'customShader' || !mat.props) {
    return [];
  }
  const p = mat.props;
  const textureIDs: TextureID[] = [];
  for (const slot of TEXTURE_SLOTS) {
    const handle = p[slot];
    // Non-numeric handles (procedural refs) aren't library textures and have no metadata.
    if (handle != null && Number.isFinite(Number(handle))) {
      textureIDs.push(Number(handle));
    }
  }
  return textureIDs;
};

export const getReferencedTextureIDs = (materials: Record<string, MaterialDef>): TextureID[] =>
  Object.values(materials).flatMap(referencedTextureIDsForDef);
