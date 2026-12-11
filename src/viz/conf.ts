import * as DetectGPU from 'detect-gpu';

import { SoftOcclusionEnabled } from './sceneDefaults';
import { mergeDeep } from './util/util';
import { isCapture, isRenderMode, qualityParam } from './capture';
import { rwritable, type TransparentWritable } from './util/TransparentWritable';

export const DefaultSceneName = 'bridge';

export const DefaultPlayerColliderHeight = 4.55;
export const DefaultPlayerColliderRadius = 0.35;
export const DefaultPlayerColliderShape = 'capsule' as const;
export const DEFAULT_FOV = 110;
export const DefaultGravity = 40;
export const DefaultJumpSpeed = 20;
export const DefaultMaxSlopeRadians = 0.8;
export const DefaultMaxPenetrationDepth = 0.075;
export const DefaultSimulationTickRateHz = 160;
export const DefaultMinJumpDelaySeconds = 0.25;

export enum GraphicsQuality {
  Low = 1,
  Medium = 2,
  High = 3,
}

export const formatGraphicsQuality = (quality: GraphicsQuality): string =>
  ({
    [GraphicsQuality.Low]: 'low',
    [GraphicsQuality.Medium]: 'medium',
    [GraphicsQuality.High]: 'high',
  })[quality];

export interface GraphicsSettings {
  quality: GraphicsQuality;
  fov: number;
  gamma: number;
  showFPSStats: boolean;
}

export interface AudioSettings {
  globalVolume: number;
  musicVolume: number;
  sfxVolume: number;
}

export interface GameplaySettings {
  /** Enables the third-person soft occlusion "x-ray" camera behavior. */
  thirdPersonXray: boolean;
}

export interface ControlsSettings {
  mouseSensitivity: number;
}

/**
 * Config that is persisted between runs and shared between scenes
 */
export interface VizConfig {
  graphics: GraphicsSettings;
  audio: AudioSettings;
  gameplay: GameplaySettings;
  controls: ControlsSettings;
}

const getGraphicsQuality = async (tierRes: DetectGPU.TierResult) => {
  try {
    if (tierRes.tier === 0) {
      console.warn('Potentially unsupported GPU detected');
      return GraphicsQuality.Medium;
    }
    // A GPU newer than the benchmark data gets detect-gpu's fallback tier 1; software renderers
    // (headless thumbnails) land there too and stay Low.
    if (tierRes.type === 'FALLBACK' && !/swiftshader|llvmpipe/i.test(tierRes.gpu ?? '')) {
      return GraphicsQuality.Medium;
    }

    if (tierRes.tier === 1) {
      return GraphicsQuality.Low;
    } else if (tierRes.tier === 2) {
      return GraphicsQuality.Medium;
    }

    return GraphicsQuality.High;
  } catch (err) {
    console.error('Error getting GPU tier', err);
    return GraphicsQuality.Medium;
  }
};

/** Bundled rather than fetched from unpkg (the package default): a cross-origin connection on
 *  the first-visit critical path, and no response at all would stall scene load. */
const GPU_BENCHMARKS = import.meta.glob<DetectGPU.ModelEntry[]>(
  '/node_modules/detect-gpu/dist/benchmarks/*.json',
  {
    import: 'default',
  }
);

const getGPUPerformanceInfo = async (): Promise<{ graphicsQuality: GraphicsQuality; gpuName: string }> => {
  if (localStorage.getItem('gpuInfo')) {
    const gpuInfo = JSON.parse(localStorage.getItem('gpuInfo') ?? '{}') as {
      graphicsQuality: GraphicsQuality;
      gpuName: string;
    };
    return gpuInfo;
  }

  const tierRes = await DetectGPU.getGPUTier({
    override: {
      loadBenchmarks: async file => {
        const load = GPU_BENCHMARKS[`/node_modules/detect-gpu/dist/benchmarks/${file}`];
        if (!load) throw new Error(`no detect-gpu benchmark data for ${file}`);
        // `getGPUTier` shifts the version header off the array it's given.
        return [...(await load())];
      },
    },
  });
  const graphicsQuality = await getGraphicsQuality(tierRes);
  const gpuName = tierRes.gpu ?? 'unknown';

  localStorage.setItem('gpuInfo', JSON.stringify({ graphicsQuality, gpuName }));

  return { graphicsQuality, gpuName };
};

const buildDefaultVizConfig = (): VizConfig => ({
  graphics: { quality: GraphicsQuality.High, fov: DEFAULT_FOV, gamma: 1.1, showFPSStats: true },
  audio: { globalVolume: 0.4, musicVolume: 0.4, sfxVolume: 0.4 },
  gameplay: { thirdPersonXray: SoftOcclusionEnabled },
  controls: { mouseSensitivity: 2 },
});

/**
 * Creates an appropriate initial viz config for a user based on estimated system performance
 */
const buildInitialVizConfig = async (): Promise<VizConfig> => {
  const { graphicsQuality, gpuName } = await getGPUPerformanceInfo();
  console.log(
    `Determined initial graphics quality of "${formatGraphicsQuality(
      graphicsQuality
    )}" for detected GPU ${gpuName}`
  );

  return {
    ...buildDefaultVizConfig(),
    graphics: { quality: graphicsQuality, fov: DEFAULT_FOV, gamma: 1.0, showFPSStats: true },
  };
};

/**
 * Loads the viz config from local storage, merging it with the default viz config
 * if it's not found or if any fields are missing.
 */
export const loadVizConfig = (): VizConfig => {
  const vizConfig = JSON.parse(globalThis.localStorage?.getItem('vizConfig') ?? '{}') as VizConfig;
  const merged = mergeDeep(buildDefaultVizConfig(), vizConfig);
  delete (merged.gameplay as GameplaySettings & { easyModeMovement?: boolean }).easyModeMovement;
  if (isCapture) return mergeDeep(merged, buildCaptureVizConfig());
  return pinnedQuality ? mergeDeep(merged, { graphics: { quality: pinnedQuality } }) : merged;
};

const parseQuality = (q: string) => {
  const quality = { low: GraphicsQuality.Low, med: GraphicsQuality.Medium, high: GraphicsQuality.High }[q];
  if (quality === undefined) throw new Error(`invalid quality=${q}; expected low|med|high`);
  return quality;
};
const pinnedQuality = isRenderMode && qualityParam ? parseQuality(qualityParam) : null;

const buildCaptureVizConfig = () => ({
  graphics: { quality: pinnedQuality!, fov: DEFAULT_FOV, gamma: 1, showFPSStats: false },
  audio: { globalVolume: 0, musicVolume: 0, sfxVolume: 0 },
  gameplay: { thirdPersonXray: false },
});

const ANISOTROPY_BY_QUALITY: Record<GraphicsQuality, number> = {
  [GraphicsQuality.Low]: 1,
  [GraphicsQuality.Medium]: 8,
  [GraphicsQuality.High]: 16,
};

/** Texture anisotropy for the current graphics quality (three clamps to the GPU limit). */
export const getDefaultAnisotropy = (): number => ANISOTROPY_BY_QUALITY[loadVizConfig().graphics.quality];

/**
 * Default texture magnification filter. Hardware anisotropic filtering is dropped when any filter is
 * NEAREST, so above low quality textures default to LINEAR (trilinear when minified) and `customShader`
 * holds samples at texel centers for the nearest look; low keeps plain NEAREST (no AF, no shader work).
 */
export const getDefaultMagFilter = (): 'linear' | 'nearest' =>
  loadVizConfig().graphics.quality > GraphicsQuality.Low ? 'linear' : 'nearest';

let initialVizConfig: Promise<VizConfig> | undefined;

/** First visit only: starts GPU detection early so scene load doesn't wait on it. */
export const prefetchInitialVizConfig = () => {
  if (!pinnedQuality && !localStorage.getItem('vizConfig')) initialVizConfig ??= buildInitialVizConfig();
};

export const getVizConfig = async (): Promise<TransparentWritable<VizConfig>> => {
  if (pinnedQuality || localStorage.getItem('vizConfig')) {
    const vizConfig = loadVizConfig();
    return rwritable(vizConfig);
  }

  const config = await (initialVizConfig ??= buildInitialVizConfig());
  localStorage.setItem('vizConfig', JSON.stringify(config));
  return rwritable(config);
};
