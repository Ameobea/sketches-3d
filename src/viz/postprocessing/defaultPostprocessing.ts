import {
  type EffectComposer,
  EffectPass,
  RenderPass,
  SMAAEffect,
  SMAAPreset,
  type Effect,
} from 'postprocessing';
import * as THREE from 'three';

import type { Viz } from 'src/viz';
import type { PostprocessingController } from 'src/viz';
import { GraphicsQuality } from 'src/viz/conf';
import { OcclusionCuller } from 'src/viz/occlusion/OcclusionCuller';
import { DepthPass, MainRenderPass } from 'src/viz/passes/depthPrepass';
import {
  buildOcclusionDepthMaterial,
  buildPlainDepthMaterial,
  CustomShaderMaterial,
  setShadowCastSide,
  syncCsmUniforms,
} from 'src/viz/shaders/customShader';
import { deriveDirectionalShadowNormalBias } from 'src/viz/helpers/lights';
import { EmissiveBypassPass, EMISSIVE_BYPASS_LAYER } from 'src/viz/passes/emissiveBypassPass';
import { EmissiveClearPass } from 'src/viz/passes/emissiveClearPass';
import { InlineEmissivePass, INLINE_EMISSIVE_LAYER } from 'src/viz/passes/inlineEmissivePass';
import { ParticlePass } from 'src/viz/passes/particlePass';
import { EmissiveBloomPass, type EmissiveBloomConfig } from 'src/viz/passes/emissiveBlurPass';
import { FinalPass, type ToneMappingMode } from 'src/viz/passes/finalPass';
import {
  TransparentPass,
  TRANSPARENT_PASS_LAYER,
  isAutoTransparentMesh,
} from 'src/viz/passes/transparentPass';
import { VolumetricPass } from 'src/viz/shaders/volumetric/volumetric';
import { StableDepthEffectComposer } from 'src/viz/passes/stableDepthComposer';
import { PomExitBufferManager } from 'src/viz/postprocessing/pomExitBuffer';
import type { SkyStack } from 'src/viz/SkyStack';
import { CascadedShadowMap } from 'src/viz/shadows/CascadedShadowMap';
import { CsmDebugBlit } from 'src/viz/shadows/CsmDebugBlit';

export const DEFAULT_EMISSIVE_BLOOM_CONFIG: Omit<EmissiveBloomConfig, 'levels'> = {
  radius: 0.35,
  intensity: 0.8,
  luminanceThreshold: 0,
  luminanceSmoothing: 0,
};

export class PostprocessingPipelineController implements PostprocessingController {
  public effectComposer: StableDepthEffectComposer;
  public depthPass: DepthPass | null;
  public depthPrePassMaterial: THREE.Material | null;
  public renderer: THREE.WebGLRenderer;
  public csm: CascadedShadowMap | null = null;
  public occlusionCuller: OcclusionCuller | null = null;
  public readonly emissiveBypassPass: EmissiveBypassPass | null;
  public readonly inlineEmissivePass: InlineEmissivePass | null;
  public readonly transparentPass: TransparentPass | null;
  public readonly particlePass: ParticlePass | null;
  private readonly emissiveBloomPass: EmissiveBloomPass | null;
  private readonly finalPass: FinalPass | null;
  private readonly renderFrameCb: (timeDiffSeconds: number) => void;
  private readonly viz: Viz;
  private pomRescanCb: (() => void) | null = null;
  /** Re-bakes shadow maps on the next frame; for pipelines built with `autoUpdateShadowMap: false`
   *  whose casters or lights change after the initial bake. */
  public invalidateShadowMap: () => void = () => {};

  constructor(
    viz: Viz,
    effectComposer: StableDepthEffectComposer,
    depthPass: DepthPass | null,
    depthPrePassMaterial: THREE.Material | null,
    renderer: THREE.WebGLRenderer,
    renderFrameCb: (timeDiffSeconds: number) => void,
    emissiveBypassPass: EmissiveBypassPass | null = null,
    emissiveBloomPass: EmissiveBloomPass | null = null,
    finalPass: FinalPass | null = null,
    inlineEmissivePass: InlineEmissivePass | null = null,
    transparentPass: TransparentPass | null = null,
    particlePass: ParticlePass | null = null
  ) {
    this.viz = viz;
    this.effectComposer = effectComposer;
    this.depthPass = depthPass;
    this.depthPrePassMaterial = depthPrePassMaterial;
    this.renderer = renderer;
    this.emissiveBypassPass = emissiveBypassPass;
    this.inlineEmissivePass = inlineEmissivePass;
    this.transparentPass = transparentPass;
    this.particlePass = particlePass;
    this.emissiveBloomPass = emissiveBloomPass;
    this.finalPass = finalPass;
    this.renderFrameCb = renderFrameCb;
  }

  get hasFinalPass(): boolean {
    return this.finalPass !== null;
  }

  setGamma(gamma: number): void {
    this.finalPass?.setGamma(gamma);
    this.viz.invalidate();
  }

  setFogEnabled(enabled: boolean): void {
    this.finalPass?.setFogEnabled(enabled);
    this.emissiveBloomPass?.setFogEnabled(enabled);
    this.particlePass?.setFogEnabled(enabled);
    this.viz.invalidate();
  }

  setCamera(camera: THREE.PerspectiveCamera | THREE.OrthographicCamera): void {
    const ortho = camera instanceof THREE.OrthographicCamera;
    for (const pass of (this.effectComposer as unknown as { passes: any[] }).passes) {
      if (pass instanceof RenderPass) {
        // DepthPass / MainRenderPass render the scene with `pass.camera` (protected on the base).
        (pass as any).camera = camera;
      } else if (
        pass instanceof EmissiveBypassPass ||
        pass instanceof InlineEmissivePass ||
        pass instanceof TransparentPass
      ) {
        pass.setMainCamera(camera);
      } else if (typeof pass.configureSampleDependentPasses === 'function') {
        // n8ao: set its scene camera and recompile the ORTHO define (only injected at configure time).
        pass.camera = camera;
        pass.configureSampleDependentPasses();
        pass.configureEffectCompositer(pass.configuration.depthBufferType, ortho);
      } else {
        // EffectPass (SMAA) consumes the scene camera via `mainCamera`; pure fullscreen passes no-op.
        pass.mainCamera = camera;
      }
    }
    this.viz.invalidate();
  }

  renderFrame(timeDiffSeconds: number): void {
    this.renderFrameCb(timeDiffSeconds);
  }

  setDepthPrePassEnabled(enabled: boolean) {
    if (this.depthPass) {
      this.depthPass.enabled = enabled;
    }
    this.renderer.autoClearDepth = !enabled;
    this.viz.invalidate();
  }

  addEmissiveBypassObject(mesh: THREE.Mesh): void {
    this.emissiveBypassPass?.addBypassMesh(mesh);
    this.viz.invalidate();
  }

  rescanBypassMeshes(scene: THREE.Scene): void {
    if (!this.emissiveBypassPass) return;
    scene.traverse(obj => {
      if (!(obj instanceof THREE.Mesh)) return;
      const mats = Array.isArray(obj.material) ? obj.material : [obj.material];
      if (mats.some(m => m?.userData?.emissiveBypass)) {
        this.emissiveBypassPass!.addBypassMesh(obj);
      }
    });
    this.viz.invalidate();
  }

  /**
   * Adopt transparent meshes added after the initial first-frame scan, and release
   * adopted ones whose materials became opaque or that left the scene.
   */
  rescanTransparentMeshes(): void {
    if (!this.transparentPass) {
      return;
    }
    this.transparentPass.syncAdoptedMeshes(this.viz.scene);
    this.viz.invalidate();
  }

  setPomRescanCb(cb: () => void): void {
    this.pomRescanCb = cb;
  }

  rescanPomMeshes(): void {
    this.pomRescanCb?.();
    this.viz.invalidate();
  }

  setEmissiveBloom({
    radius,
    intensity,
    luminanceThreshold,
    luminanceSmoothing,
    luminanceSoftKnee,
  }: {
    radius?: number;
    intensity?: number;
    luminanceThreshold?: number;
    luminanceSmoothing?: number;
    luminanceSoftKnee?: number;
  }): void {
    if (radius !== undefined) this.emissiveBloomPass?.setRadius(radius);
    if (intensity !== undefined) this.finalPass?.setBloomIntensity(intensity);
    if (luminanceThreshold !== undefined) this.emissiveBloomPass?.setLuminanceThreshold(luminanceThreshold);
    if (luminanceSmoothing !== undefined) this.emissiveBloomPass?.setLuminanceSmoothing(luminanceSmoothing);
    if (luminanceSoftKnee !== undefined) this.emissiveBloomPass?.setLuminanceSoftKnee(luminanceSoftKnee);
    this.viz.invalidate();
  }
}

export interface ToneMappingConfig {
  mode?: ToneMappingMode;
  exposure?: number;
}

export interface CsmConfig {
  /** The scene's sun. CSM takes over its shadows; `castShadow` is forced off (we own the maps). */
  light: THREE.DirectionalLight;
  cascades?: number;
  maxDistance?: number;
  lambda?: number;
  mapSize?: number;
  lightMargin?: number;
  pcfRadius?: number;
  normalBias?: number;
  /** Draw per-cascade depth thumbnails bottom-left for debugging. */
  debugBlit?: boolean;
  /** Tint direct sunlight by cascade (red/green/blue/…) to visualize cascade selection. */
  debugTint?: boolean;
}

export interface ConfigureDefaultPostprocessingPipelineParams {
  viz: Viz;
  quality: GraphicsQuality;
  addMiddlePasses?: (composer: EffectComposer, viz: Viz, quality: GraphicsQuality) => void;
  toneMapping?: ToneMappingConfig;
  postEffects?: Effect[];
  autoUpdateShadowMap?: boolean;
  enableAntiAliasing?: boolean;
  useDepthPrePass?: boolean;
  emissiveBypass?: boolean;
  /**
   * Config for the emissive bloom pass. Only used when `emissiveBypass` is true.
   * `levels` defaults to a quality-dependent value if not set:
   *   Low → 4, Medium → 6, High → 8.
   * Pass `null` to disable the bloom pass entirely (emissive bypass compositing still runs).
   */
  emissiveBloom?: EmissiveBloomConfig | null;
  /**
   * Intensity of the dedicated ambient light used exclusively by the emissive bypass render
   * (layer 31). Decouples portal/bypass-mesh brightness from the main scene's ambient light
   * so that dimming scene lights does not affect emissive bypass objects.
   * Only relevant when `emissiveBypass` is true. Default: 2.8 (nexus baseline).
   */
  emissiveBypassAmbientIntensity?: number;
  /** See doc comment of `FinalPass` for usage of this. */
  fogShader?: string;
  /**
   * Unified sky sub-pipeline. When provided, its pass is inserted immediately
   * after the main render pass; it owns the emissive RT that is then shared
   * with the emissive bypass pass (bypass meshes render on top of sky content).
   * Requires `useDepthPrePass: true` and `emissiveBypass: true`.
   */
  skyStack?: SkyStack;
  /**
   * Enable the back-face-depth-bounded POM silhouette runtime (exit-distance
   * prerender + capped RT pool) for any `pom.boundedSilhouette` materials in
   * the scene. Default `false` — when off, nothing POM-related is registered or
   * allocated. When on, a one-shot deferred scene scan instantiates the
   * machinery only if such a mesh actually exists (otherwise it stays inert).
   * See `src/viz/postprocessing/pomExitBuffer.ts`.
   */
  pomExitBuffers?: boolean;
  /**
   * Opt a scene into custom cascaded shadow maps for its sun (large-scale directional shadows).
   * customShader-only and mutually exclusive with volumetric/godray shadows. See `shadows/CascadedShadowMap`.
   */
  csm?: CsmConfig;
  /**
   * Close the second-depth ("peter-panning") shadow gap at wall/floor contacts: cast
   * `DoubleSide` into shadow maps and auto-derive a texel-scaled `normalBias` for every
   * shadow-casting directional light (which suppresses the self-shadow acne DoubleSide casting
   * would otherwise reintroduce). Default `true`. Automatically skipped when
   * `renderer.shadowMap.type === VSMShadowMap` (VSM already front-casts). Opt a single light out
   * of the bias derivation with `light.userData.skipAutoShadowBias = true`. See
   * `setShadowCastSide` / `deriveDirectionalShadowNormalBias`.
   */
  shadowContactFix?: boolean;
  /**
   * Skip meshes hidden behind the previous frames' prepass depth (see `OcclusionCuller`). Requires
   * `useDepthPrePass`. Overridable with `?occlusionCulling=0|1`. Opt a mesh out with
   * `mesh.userData.noOcclusionCull`.
   */
  occlusionCulling?: boolean;
}

const enableCsmOnSceneMaterials = (scene: THREE.Scene) => {
  scene.traverse(obj => {
    const mat = (obj as THREE.Mesh).material;
    if (!mat) {
      return;
    }
    for (const m of Array.isArray(mat) ? mat : [mat]) {
      if (m instanceof CustomShaderMaterial) {
        m.defines.USE_CSM = '1';
        m.needsUpdate = true;
      }
    }
  });
};

export const configureDefaultPostprocessingPipeline = ({
  viz,
  quality,
  addMiddlePasses,
  toneMapping = {},
  postEffects,
  autoUpdateShadowMap = false,
  enableAntiAliasing = true,
  useDepthPrePass = true,
  emissiveBypass = false,
  emissiveBloom = {} as EmissiveBloomConfig | null,
  emissiveBypassAmbientIntensity = 2.8,
  fogShader,
  skyStack,
  pomExitBuffers = false,
  shadowContactFix = true,
  csm: csmConfig,
  occlusionCulling = false,
}: ConfigureDefaultPostprocessingPipelineParams): PostprocessingPipelineController => {
  const applyShadowContactFix = shadowContactFix && viz.renderer.shadowMap.type !== THREE.VSMShadowMap;
  if (applyShadowContactFix) {
    setShadowCastSide(viz.scene, THREE.DoubleSide);
  }

  if (skyStack) {
    if (!useDepthPrePass) {
      throw new Error('skyStack requires useDepthPrePass: true (needs stable depth target).');
    }
    if (!emissiveBypass) {
      throw new Error('skyStack requires emissiveBypass: true (sky RT feeds the emissive composite).');
    }
  }
  const effectComposer = new StableDepthEffectComposer(viz.renderer, {
    multisampling: 0,
    frameBufferType: THREE.HalfFloatType,
  });

  let renderPass: MainRenderPass | RenderPass;
  let depthPass: DepthPass | null = null;
  let depthPrePassMaterial: THREE.Material | null = null;
  let transparentPass: TransparentPass | null = null;
  let occlusionCuller: OcclusionCuller | null = null;

  if (useDepthPrePass) {
    viz.renderer.autoClear = false;
    viz.renderer.autoClearColor = true;
    viz.renderer.autoClearDepth = false;
    depthPrePassMaterial = buildOcclusionDepthMaterial();
    depthPrePassMaterial.side = THREE.FrontSide;
    const plainDepthMaterial = buildPlainDepthMaterial();
    plainDepthMaterial.side = THREE.FrontSide;
    depthPass = new DepthPass(viz.scene, viz.camera, depthPrePassMaterial, false, plainDepthMaterial);
    depthPass.skipShadowMapUpdate = true;
    effectComposer.addPass(depthPass);

    const override = new URLSearchParams(window.location.search).get('occlusionCulling');
    if (override ? override === '1' : occlusionCulling) {
      occlusionCuller = new OcclusionCuller(viz.renderer);
      depthPass.occlusionCuller = occlusionCuller;
      viz.registerDestroyedCb(() => occlusionCuller!.dispose());
    }

    const mainRenderPass = new MainRenderPass(viz.scene, viz.camera);
    mainRenderPass.skipShadowMapUpdate = !autoUpdateShadowMap;
    mainRenderPass.needsDepthTexture = true;
    effectComposer.addPass(mainRenderPass);
    renderPass = mainRenderPass;

    if (skyStack) {
      const stableDepthTgt = effectComposer.stableDepthTarget;
      if (!stableDepthTgt) {
        throw new Error('skyStack: stableDepthTarget was not created after adding MainRenderPass.');
      }
      if (!stableDepthTgt.depthTexture) {
        throw new Error('skyStack: stableDepthTarget has no depthTexture.');
      }
      skyStack.setSceneDepth(stableDepthTgt.depthTexture);
      // Share stableDepth's depthTexture as emissiveRT's depth attachment so
      // EmissiveBypassPass depth-tests bypass meshes without a per-frame depth blit.
      skyStack.pass.setEmissiveDepthTexture(stableDepthTgt.depthTexture as THREE.DepthTexture);
      viz.scene.background = null;
      // Zero emissiveRT before the sky (the first producer) composites into it.
      effectComposer.addPass(new EmissiveClearPass(skyStack.emissiveRT));
      effectComposer.addPass(skyStack.pass);
    }

    // Transparent meshes render here — after the sky composite, before scene middle
    // passes — so they blend over defined content (sky included) and the volumetric
    // fog composites over them. See TransparentPass for the adoption rules.
    const transparentStableDepth = effectComposer.stableDepthTarget;
    if (transparentStableDepth?.depthTexture) {
      transparentPass = new TransparentPass(viz.scene, viz.camera as THREE.PerspectiveCamera);
      transparentPass.setStableDepthTexture(transparentStableDepth.depthTexture as THREE.DepthTexture);
      effectComposer.addPass(transparentPass);
    }
  } else {
    renderPass = new RenderPass(viz.scene, viz.camera);
    effectComposer.addPass(renderPass);
  }

  // Emissive producers run before the scene's middle passes so the volumetric fog
  // composites over their scene-color writes and its coverage alpha (written into
  // the scene buffer by VolumetricPass) survives to FinalPass. The bloom blur runs
  // after the middle passes, off the completed emissiveRT.
  let emissiveBypassPass: EmissiveBypassPass | null = null;
  let inlineEmissivePass: InlineEmissivePass | null = null;
  if (emissiveBypass) {
    const { width, height } = viz.renderer.domElement;

    emissiveBypassPass = new EmissiveBypassPass(
      viz.scene,
      viz.camera as THREE.PerspectiveCamera,
      width,
      height,
      skyStack?.emissiveRT
    );

    const stableDepthTgt = effectComposer.stableDepthTarget;
    if (!stableDepthTgt) {
      throw new Error(
        'emissiveBypass requires a depth source. Enable useDepthPrePass=true or add a fogShader to ensure a depth texture is allocated before the emissive bypass pass.'
      );
    }
    // Share the composer's stable depth as emissiveRT's depth attachment.
    // No-op when SkyStack provided the external RT (it wired its own depth above).
    emissiveBypassPass.setStableDepthTexture(stableDepthTgt.depthTexture as THREE.DepthTexture);

    // Zero emissiveRT before the producers composite. With SkyStack the clear is
    // added ahead of the sky pass (the first producer) instead.
    if (!skyStack) {
      effectComposer.addPass(new EmissiveClearPass(emissiveBypassPass.emissiveRT));
    }
    effectComposer.addPass(emissiveBypassPass);

    // Inline-emissive meshes render once into [sceneColor, emissiveRT], after the
    // bypass pass and before bloom so the inline emissive blooms too.
    inlineEmissivePass = new InlineEmissivePass(
      viz.scene,
      viz.camera as THREE.PerspectiveCamera,
      width,
      height,
      emissiveBypassPass.emissiveRT
    );
    inlineEmissivePass.setStableDepthTexture(stableDepthTgt.depthTexture as THREE.DepthTexture);
    effectComposer.addPass(inlineEmissivePass);

    // emissive pass objects shouldn't be impacted by the main scene's lighting, so we create a
    // dedicated static light just for that pass.
    const bypassAmbientLight = new THREE.AmbientLight(0xffffff, emissiveBypassAmbientIntensity);
    bypassAmbientLight.layers.disableAll();
    bypassAmbientLight.layers.enable(EMISSIVE_BYPASS_LAYER);
    viz.scene.add(bypassAmbientLight);
  }

  addMiddlePasses?.(effectComposer, viz, quality);

  // A VolumetricPass exports fog coverage in the scene buffer's alpha channel, which attenuates
  // the distance fog so it doesn't repaint content hidden under opaque fog. That contract is only
  // exact for opaque coverage, so with a ParticlePass the distance fog is applied there, before
  // its particles; it also applies the coverage to emissiveRT, and FinalPass keeps the fog for
  // the emissive composite only.
  const hasVolumetricPass = (effectComposer as unknown as { passes: { enabled: boolean }[] }).passes.some(
    p => p.enabled && p instanceof VolumetricPass
  );
  let particlePass: ParticlePass | null = null;
  const particleDepth = effectComposer.stableDepthTarget?.depthTexture;
  if (emissiveBypassPass && particleDepth) {
    const { width, height } = viz.renderer.domElement;
    particlePass = new ParticlePass(viz, width, height, emissiveBypassPass.emissiveRT, {
      fogShader,
      hasEmissiveRT: true,
      sceneAlphaIsCoverage: hasVolumetricPass,
      // Only a SkyStack puts far-plane content (the sky) into the emissive buffer; without one
      // it holds near-field glowing meshes that should punch through fog behind them (e.g.
      // nexus portals over the pit fog).
      coverageAttenuatesEmissive: !!skyStack,
    });
    particlePass.setStableDepthTexture(particleDepth as THREE.DepthTexture);
    effectComposer.addPass(particlePass);
  }
  const fogCoverageInAlpha = hasVolumetricPass || particlePass !== null;

  if (postEffects?.length) {
    const hdrFxPass = new EffectPass(viz.camera, ...postEffects);
    effectComposer.addPass(hdrFxPass);
  }

  let emissiveBlurPass: EmissiveBloomPass | null = null;
  if (emissiveBypassPass && emissiveBloom !== null) {
    const qualityLevels = {
      [GraphicsQuality.Low]: 3,
      [GraphicsQuality.Medium]: 5,
      [GraphicsQuality.High]: 6,
    };
    const bloomConfig: EmissiveBloomConfig = {
      levels: qualityLevels[quality],
      ...DEFAULT_EMISSIVE_BLOOM_CONFIG,
      ...emissiveBloom,
    };
    emissiveBlurPass = new EmissiveBloomPass(emissiveBypassPass.emissiveRT, bloomConfig, fogShader, viz);
    effectComposer.addPass(emissiveBlurPass);
  }

  // Defer mesh pass assignment to the first render frame. By then viz.scene.add(loadedWorld)
  // (and any other scene population) has completed, regardless of which setup path was used.
  if (emissiveBypassPass || inlineEmissivePass || transparentPass) {
    let autoAssigned = false;
    viz.registerBeforeRenderCb(() => {
      if (autoAssigned) {
        return;
      }

      autoAssigned = true;
      viz.scene.traverse(obj => {
        if (!(obj instanceof THREE.Mesh)) {
          return;
        }

        const mats = Array.isArray(obj.material) ? obj.material : [obj.material];
        if (mats.some(m => m?.userData?.emissiveBypass)) {
          emissiveBypassPass?.addBypassMesh(obj);
        } else if (mats.some(m => m?.userData?.inlineEmissiveBypass)) {
          inlineEmissivePass?.addMesh(obj);
        } else if (transparentPass && isAutoTransparentMesh(obj)) {
          transparentPass.addTransparentMesh(obj);
        }
      });
    });
  }

  let pomManager: PomExitBufferManager | null = null;
  let pomRescanCb: (() => void) | null = null;
  if (pomExitBuffers) {
    pomRescanCb = () => {
      if (pomManager) {
        pomManager.rescan();
        return;
      }
      pomManager = PomExitBufferManager.tryCreate(viz);
    };
    const detect = () => {
      viz.unregisterBeforeRenderCb(detect);
      pomRescanCb!();
    };
    viz.registerBeforeRenderCb(detect);
  }

  // we do our own tone mapping in `FinalPass`
  viz.renderer.toneMapping = THREE.NoToneMapping;

  const finalEmissiveTexture = emissiveBypassPass?.emissiveRT.texture ?? null;

  const finalPass = new FinalPass(viz, {
    toneMapping: toneMapping.mode ?? 'aces',
    exposure: toneMapping.exposure ?? 1.0,
    emissiveBuffer: finalEmissiveTexture,
    emissiveBloomBuffer: emissiveBlurPass?.bloomTexture ?? null,
    bloomIntensity: emissiveBlurPass?.intensity ?? 1.0,
    fogShader,
    fogCoverageInAlpha,
    scenePrefogged: particlePass !== null && !!fogShader,
  });
  effectComposer.addPass(finalPass);

  if (enableAntiAliasing) {
    const smaaEffect = new SMAAEffect({
      preset: {
        [GraphicsQuality.Low]: SMAAPreset.LOW,
        [GraphicsQuality.Medium]: SMAAPreset.MEDIUM,
        [GraphicsQuality.High]: SMAAPreset.HIGH,
      }[quality],
    });
    const smaaPass = new EffectPass(viz.camera, smaaEffect);
    smaaPass.renderToScreen = true;
    effectComposer.addPass(smaaPass);
  } else {
    finalPass.renderToScreen = true;
  }

  let csm: CascadedShadowMap | null = null;
  let csmDebugBlit: CsmDebugBlit | null = null;
  if (csmConfig) {
    csmConfig.light.castShadow = false;
    csm = new CascadedShadowMap({
      camera: viz.camera as THREE.PerspectiveCamera,
      light: csmConfig.light,
      cascades: csmConfig.cascades,
      maxDistance: csmConfig.maxDistance,
      lambda: csmConfig.lambda,
      mapSize: csmConfig.mapSize,
      lightMargin: csmConfig.lightMargin,
      pcfRadius: csmConfig.pcfRadius,
      normalBias: csmConfig.normalBias,
    });
    enableCsmOnSceneMaterials(viz.scene);
    if (csmConfig.debugBlit) {
      csmDebugBlit = new CsmDebugBlit(csm);
    }
  }

  let didRenderShadowMap = false;
  let shadowMapDirty = false;
  const shadowBakeCamera = new THREE.OrthographicCamera(-1e-3, 1e-3, 1e-3, -1e-3, 0, 1e-3);
  shadowBakeCamera.position.set(0, 1e7, 0);
  const shadowBakeTarget = new THREE.WebGLRenderTarget(1, 1);
  let didShadowContactSetup = false;
  let didComputeCsmCasterBounds = false;
  let sceneGeomReady = false;
  viz.awaitPhysicsStartupBarriers().then(() => {
    sceneGeomReady = true;
  });

  viz.renderer.shadowMap.autoUpdate = autoUpdateShadowMap;
  viz.renderer.shadowMap.needsUpdate = autoUpdateShadowMap;
  // POM exit-buffer prerender must run here, not in a before-render cb — see
  // `PomExitBufferManager.update` for why.
  const composerRender = (timeDiffSeconds: number) => {
    pomManager?.update();
    if (occlusionCuller) {
      occlusionCuller.run(viz.scene, viz.camera, () => effectComposer.render(timeDiffSeconds));
    } else {
      effectComposer.render(timeDiffSeconds);
    }
  };
  const renderFrame = (timeDiffSeconds: number) => {
    if (applyShadowContactFix && !didShadowContactSetup && sceneGeomReady) {
      didShadowContactSetup = true;
      setShadowCastSide(viz.scene, THREE.DoubleSide);
      viz.scene.traverse(obj => {
        if (obj instanceof THREE.DirectionalLight && obj.castShadow && !obj.userData.skipAutoShadowBias) {
          deriveDirectionalShadowNormalBias(obj);
        }
      });
    }

    if (!didRenderShadowMap && viz.renderer.shadowMap.enabled && !autoUpdateShadowMap && sceneGeomReady) {
      didRenderShadowMap = true;
      viz.renderer.shadowMap.needsUpdate = true;
      viz.scene.traverse(obj => {
        if (!(obj instanceof THREE.DirectionalLight) || !obj.castShadow) {
          return;
        }
        obj.shadow.camera.updateProjectionMatrix();
        obj.shadow.needsUpdate = true;
      });
      // Make inline-emissive + adopted transparent meshes (off layer 0) visible to
      // three's shadow-caster filter (which tests the main camera's layers) for this
      // single baked frame, so they cast into the baked map; every subsequent color
      // frame has them disabled.
      if (inlineEmissivePass) {
        viz.camera.layers.enable(INLINE_EMISSIVE_LAYER);
      }
      if (transparentPass) {
        viz.camera.layers.enable(TRANSPARENT_PASS_LAYER);
      }
      composerRender(timeDiffSeconds);
      if (inlineEmissivePass) {
        viz.camera.layers.disable(INLINE_EMISSIVE_LAYER);
      }
      if (transparentPass) {
        viz.camera.layers.disable(TRANSPARENT_PASS_LAYER);
      }
      viz.scene.traverse(obj => {
        if (!(obj instanceof THREE.DirectionalLight)) {
          return;
        }
        obj.shadow.needsUpdate = false;
        obj.shadow.autoUpdate = false;
      });
      viz.renderer.shadowMap.autoUpdate = false;
    }

    if (shadowMapDirty && viz.renderer.shadowMap.enabled) {
      shadowMapDirty = false;
      // three only renders shadow maps as part of a scene render and filters casters by that
      // render's camera layers, so bake through a camera that sees every caster layer but whose
      // frustum contains nothing: off-layer-0 casters land in the maps without a color draw.
      shadowBakeCamera.layers.mask = viz.camera.layers.mask;
      if (inlineEmissivePass) shadowBakeCamera.layers.enable(INLINE_EMISSIVE_LAYER);
      if (transparentPass) shadowBakeCamera.layers.enable(TRANSPARENT_PASS_LAYER);
      const prevTarget = viz.renderer.getRenderTarget();
      viz.renderer.shadowMap.needsUpdate = true;
      viz.renderer.setRenderTarget(shadowBakeTarget);
      viz.renderer.render(viz.scene, shadowBakeCamera);
      viz.renderer.setRenderTarget(prevTarget);
    }

    if (csm) {
      if (!didComputeCsmCasterBounds && sceneGeomReady) {
        didComputeCsmCasterBounds = true;
        csm.computeCasterBounds(viz.scene);
      }
      csm.update();
      csm.renderCascades(viz.renderer, viz.scene);
      syncCsmUniforms(csm, csmConfig!.debugTint ?? false);
    }
    composerRender(timeDiffSeconds);
    csmDebugBlit?.render(viz.renderer, csm!.cascades);
  };
  viz.setRenderOverride(renderFrame);

  const controller = new PostprocessingPipelineController(
    viz,
    effectComposer,
    depthPass,
    depthPrePassMaterial,
    viz.renderer,
    renderFrame,
    emissiveBypassPass,
    emissiveBlurPass,
    finalPass,
    inlineEmissivePass,
    transparentPass,
    particlePass
  );
  controller.csm = csm;
  controller.occlusionCuller = occlusionCuller;
  controller.invalidateShadowMap = () => {
    shadowMapDirty = true;
    viz.invalidate();
  };
  if (pomRescanCb) {
    controller.setPomRescanCb(pomRescanCb);
  }
  viz.postprocessingController = controller;
  viz.registerResizeCb(() => {
    const logicalSize = viz.renderer.getSize(new THREE.Vector2());
    effectComposer.setSize(logicalSize.x, logicalSize.y);
  });
  controller.setGamma(viz.vizConfig.current.graphics.gamma);
  return controller;
};
