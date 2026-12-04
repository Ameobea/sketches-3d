import * as THREE from 'three';
import { VizStats } from './util/vizStats';
import { DRACOLoader } from 'three/examples/jsm/loaders/DRACOLoader.js';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';

import { setupPlayerCharacter } from './character/PlayerCharacter';
import { RectAreaLightUniformsLib } from 'three/examples/jsm/lights/RectAreaLightUniformsLib.js';

import { initSentry } from 'src/sentry';
import { buildDefaultSfxConfig, SoundEngine } from './audio/SoundEngine';
import { getAmmoJS, BulletPhysics } from './collision';
import {
  FlightPlayer,
  RecorderEventType,
  fetchReplayForPlay,
  preFetchFlightRecorderWasm,
} from './flightRecorder';
import * as Conf from './conf';
import { InlineConsole } from './helpers/inlineConsole';
import { initPlayerKinematicsDebugger } from './helpers/playerKinematicsDebugger/playerKinematicsDebuggerInit.svelte.ts';
import { initEulerDebugger, initPosDebugger } from './helpers/posDebugger';
import { initTargetDebugger } from './helpers/targetDebugger';
import { PcfSoftShadowRadius } from './helpers/lights';
import { Inventory } from './inventory/Inventory';
import type { SceneConfig, SceneDef, ViewMode } from './scenes';
import { buildDefaultSceneConfig, DefaultTopDownCameraFOV } from './sceneDefaults';
import { DefaultTopDownCameraRotation } from './clientDefaults';
import type { CameraController } from './cameraController';
import {
  resetCustomShaderGlobals,
  getPlayerShadowUniforms,
  precompileOcclusionShaderVariants,
  updateAaPixelScale,
} from './shaders/customShader';
import { clearPhysicsBinding } from './util/physics';
import { clamp, delay, mergeDeep, mix, type PopupScreenFocus } from './util/util.ts';
import { rwritable, type TransparentWritable } from './util/TransparentWritable.ts';
import { buildEasingFn, EasingFnType } from './util/easingFns.ts';
import { ensureGlPositionInvariant } from './shaders/glPositionInvariant';
import type { Unsubscriber } from 'svelte/store';
import { unmount } from 'svelte';
import type { OrbitControls } from 'three/examples/jsm/Addons.js';
import { LoadOrbitControls } from './preloadCache';
import { loadLevelDef, type LevelLoadHandle } from './levelDef/loadLevelDef';
import type { ParticleSystem } from './particles/ParticleSystem';
import { GeoscriptExecutor } from 'src/geoscript/geoscriptExecutor';
import type { LevelDef } from './levelDef/types';
import { OverlayMSAARenderer } from './gizmos/overlayMSAA';
import { FrameGovernor, MAX_FRAME_DELTA_SECONDS } from './frameGovernor';
import { initCapture, isCapture, isRenderMode } from './capture';

// `RectAreaLight`s render with undefined data unless their LTC lookup textures
// are bound. `init()` recreates them, so it's guarded to run once.
let ltcUniformsInitialized = false;
const ensureRectAreaLightUniforms = () => {
  if (ltcUniformsInitialized) {
    return;
  }
  RectAreaLightUniformsLib.init();
  ltcUniformsInitialized = true;
};

export interface PostprocessingController {
  setGamma(value: number): void;
  /**
   * Toggle the post-processing fog (FinalPass + EmissiveBloomPass filter).
   * No-op for pipelines that didn't supply a `fogShader`. Recompiles the
   * affected shader programs the first time the state changes.
   */
  setFogEnabled(enabled: boolean): void;
  readonly hasFinalPass: boolean;
  readonly emissiveBypassPass: { addBypassMesh(mesh: THREE.Mesh): void } | null;
  readonly inlineEmissivePass: {
    addMesh(mesh: THREE.Mesh): void;
    removeMesh(mesh: THREE.Mesh): void;
  } | null;
  rescanPomMeshes(): void;
  /** Adopt transparent meshes added to the scene after the initial first-frame scan. */
  rescanTransparentMeshes(): void;
  /** Re-point every pass at a new scene camera (e.g. perspective↔orthographic swap). */
  setCamera?(camera: THREE.PerspectiveCamera | THREE.OrthographicCamera): void;
  invalidateShadowMap?(): void;
}

export interface FpPlayerStateGetters {
  getVerticalVelocity: () => number;
  getIsJumping: () => boolean;
  getJumpAxis: () => [number, number, number];
  getExternalVelocity: () => [number, number, number];
  /** Input-driven walk velocity in units/s (excludes external + vertical velocity). */
  getWalkVelocity: () => [number, number, number];
  getIsDashing: () => boolean;
  getIsOnGround: () => boolean;
  getPlayerPos: () => [number, number, number];
  /** Magnitude of (walk + external + vertical * up). */
  getTotalVelocityMagnitude: () => number;
  /** Boost surface chargeup blend factor in [0, 1]; 0 when no boost is active. */
  getBoostChargeRatio: () => number;
}

const setupOrbitControls = async (
  canvas: HTMLCanvasElement,
  camera: THREE.Camera,
  pos: THREE.Vector3,
  target: THREE.Vector3
) => {
  const { OrbitControls } = await LoadOrbitControls.get();
  const controls = new OrbitControls(camera, canvas);
  controls.enableDamping = true;
  controls.dampingFactor = 0.1;
  camera.position.set(pos.x, pos.y, pos.z);
  controls.target.set(target.x, target.y, target.z);
  controls.update();

  (window as any).getView = () =>
    console.log({ pos: camera.position.toArray(), target: controls.target.toArray() });
  (window as any).recordPos = () =>
    JSON.stringify({ pos: camera.position.toArray(), target: controls.target.toArray() });

  return controls;
};

export const applyGraphicsSettings = (viz: Viz, graphics: Conf.GraphicsSettings) => {
  if (viz.camera instanceof THREE.PerspectiveCamera) {
    viz.camera.fov = graphics.fov;
    viz.camera.updateProjectionMatrix();
  }
  viz.setStatsEnabled(graphics.showFPSStats);
  viz.postprocessingController?.setGamma(graphics.gamma);
};

export const applyAudioSettings = (audio: Conf.AudioSettings) => {
  const ctx = new AudioContext();
  const masterVolumeNode = (ctx as any).masterVolume as GainNode;
  masterVolumeNode.gain.value = 0;
  masterVolumeNode.gain.linearRampToValueAtTime(audio.globalVolume, ctx.currentTime + 0.1);
  const musicVolumeNode = (ctx as any).globalVolume as GainNode;
  musicVolumeNode.gain.setTargetAtTime(audio.musicVolume, ctx.currentTime, 0.03);
};

export interface ControlState {
  cameraControlEnabled: boolean;
  movementEnabled: boolean;
}

interface ViewModeInterpolationState {
  startTimeSecs: number;
  durationSecs: number;
  startCameraPos: THREE.Vector3;
  startCameraRot: THREE.Euler;
  startCameraFov: number;
  endCameraPos: THREE.Vector3;
  endCameraRot: THREE.Euler;
  endCameraFov: number;
}

/** `THREE.Timer` with a writable elapsed time, so pause and capture can pin it. */
class VizClock extends THREE.Timer {
  elapsed = 0;
  override update(timestamp?: number) {
    super.update(timestamp);
    this.elapsed += this.getDelta();
    return this;
  }
  override getElapsed() {
    return this.elapsed;
  }
}

/** Returning `false` means nothing was drawn this frame, which skips the overlay pass too. */
type RenderOverride = (timeDiffSeconds: number) => void | false;

export class Viz {
  public camera!: THREE.PerspectiveCamera | THREE.OrthographicCamera;
  public renderer!: THREE.WebGLRenderer;
  public stats: VizStats | null = null;
  public sceneName: string;
  public clock = new VizClock();
  public inventory: Inventory = new Inventory();
  public sfxManager: SoundEngine;
  public scene: THREE.Scene = new THREE.Scene();
  /**
   * Overlay scene rendered after all postprocessing with a fresh depth buffer.
   * Use for editor gizmos and other always-on-top overlays that must not be
   * affected by fog, bloom, or tone mapping.
   */
  public overlayScene: THREE.Scene = new THREE.Scene();
  /** Lazily allocated so scenes that never use the overlay don't pay for a multisample target. */
  private overlayRenderer: OverlayMSAARenderer | null = null;
  public paused: TransparentWritable<boolean>;
  public popupCalled: TransparentWritable<PopupScreenFocus>;
  public collisionWorldLoadedCbs: ((fpCtx: BulletPhysics) => void)[] = [];
  public fpCtx: BulletPhysics | undefined;
  /**
   * When true, SceneRuntime suspends behavior and spawner ticks.  Set by the
   * level editor while in edit mode so that behavior-driven transforms don't
   * fight with authoring.  The physics world keeps ticking either way.
   */
  public behaviorsPaused: boolean = false;
  /**
   * Persistent user-configurable settings, mostly set via the pause menu.
   */
  public vizConfig: TransparentWritable<Conf.VizConfig> = rwritable(Conf.loadVizConfig());
  public postprocessingController: PostprocessingController | null = null;
  public sceneConf!: SceneConfig;
  public keyStates: Record<string, boolean> = {};
  /**
   * Initially defined by the scene config, but can be changed at runtime.
   */
  public spawnPos!: { pos: THREE.Vector3; rot: THREE.Vector3 };
  public controlState: ControlState = { cameraControlEnabled: true, movementEnabled: true };
  /**
   * Camera controller for first-person and third-person modes.
   * Created when BulletPhysics initializes; undefined for orbit-only scenes.
   */
  public cameraController: CameraController | undefined;
  /**
   * Only set if view mode is 'orbit'
   */
  public orbitControls: OrbitControls | null = null;

  private resizeCbs: (() => void)[] = [];
  private viewportResizeObserver: ResizeObserver | null = null;
  private onDestroyedCbs: (() => void)[] = [];
  private isDestroyed = false;
  private beforeRenderCbs: {
    cb: (curTimeSeconds: number, tDiffSeconds: number) => void;
    priority: number;
  }[] = [];
  private afterRenderCbs: ((curTimeSeconds: number, tDiffSeconds: number) => void)[] = [];
  private animateHandle: number = 0;
  /** Distinct from `animateHandle`, which is 0 for the duration of an `animate` call. */
  private loopRunning = false;
  private captureFrozen = false;
  private captureElapsedSeconds = 0;
  private distanceSwapEntries: {
    mesh: THREE.Mesh;
    baseMat: THREE.Material;
    replacementMat: THREE.Material;
    distance: number;
  }[] = [];
  private renderOverride: RenderOverride | null = null;
  public frameGovernor: FrameGovernor | null = null;
  private isBlurred = false;
  /**
   * State used to manage smoothly interpolating camera when switching view modes.
   */
  private viewModeInterpolationState: ViewModeInterpolationState | null = null;
  private onRespawnCBs: (() => void)[] = [];
  private physicsStartupBarrierCount = 0;
  private physicsStartupBarriersResolved = false;
  private resolvePhysicsStartupBarriers!: () => void;
  private physicsStartupBarriersPromise: Promise<void> = new Promise<void>(resolve => {
    this.resolvePhysicsStartupBarriers = () => {
      this.physicsStartupBarriersResolved = true;
      resolve();
    };
  });
  private inlineConsole =
    window.location.href.includes('localhost') &&
    !window.location.href.includes('geoscript') &&
    !window.location.href.includes('geotoy')
      ? new InlineConsole()
      : undefined;
  private didManuallyLockPointer = false;
  private pointerLockRequestInFlight = false;
  private pausedElapsed: number | null = null;
  private unsubscribePauseStateChange: Unsubscriber | null = null;
  private lastPauseState: boolean | null = null;
  private customKeyEventMap = new Map<string, (event: KeyboardEvent) => void>();
  public levelLoadHandle: LevelLoadHandle | null = null;
  /** Drawn by the pipeline's `ParticlePass`; entries dispose themselves via `registerDestroyedCb`. */
  public particleSystems: ParticleSystem[] = [];

  constructor(
    paused: TransparentWritable<boolean>,
    popupCalled: TransparentWritable<PopupScreenFocus>,
    sceneDef: SceneDef,
    sceneName: string
  ) {
    this.paused = paused;
    this.popupCalled = popupCalled;
    this.sceneName = sceneName;
    this.sfxManager = new SoundEngine({ enabled: sceneDef.audio !== false });

    this.setupCameraAndRenderer(sceneDef);
    this.sfxManager.setCamera(this.camera);

    window.addEventListener('resize', this.onWindowResize);
    if (typeof ResizeObserver !== 'undefined') {
      this.viewportResizeObserver = new ResizeObserver(this.onWindowResize);
      this.viewportResizeObserver.observe(document.documentElement);
    }

    this.registerBeforeRenderCb(() => {
      for (const { mesh, baseMat, replacementMat, distance } of this.distanceSwapEntries) {
        const distanceToCamera = this.camera.position.distanceTo(mesh.position);
        if (distanceToCamera < distance) {
          mesh.material = baseMat;
        } else {
          mesh.material = replacementMat;
        }
      }
    });

    (window as any).vizCapture = {
      freeze: this.captureFreeze,
      frame: this.captureFrame,
      resume: this.captureResume,
    };
  }

  private setupCameraAndRenderer = (sceneDef: SceneDef) => {
    try {
      (screen.orientation as any).lock('landscape').catch(() => 0);
    } catch (_err) {
      // pass
    }

    this.scene.background = new THREE.Color(0x020202);

    const near = 0.07;
    const far = 3_000;
    this.camera = new THREE.PerspectiveCamera(
      Conf.DEFAULT_FOV,
      window.innerWidth / window.innerHeight,
      near,
      far
    );
    this.camera.matrixAutoUpdate = true;
    this.camera.rotation.order = 'YXZ';

    this.renderer = new THREE.WebGLRenderer({
      // we do manual antialiasing when needed
      antialias: false,
      powerPreference: 'high-performance',
      stencil: false,
      // older scenes render directly to the canvas without a composer and need the default depth buffer
      depth: true,
      logarithmicDepthBuffer: false,
      premultipliedAlpha: false,
      preserveDrawingBuffer: isRenderMode,
    });

    ensureRectAreaLightUniforms();
    ensureGlPositionInvariant();

    // backwards compat
    if (sceneDef.legacyLights) {
      (this.renderer as any).useLegacyLights = true;
      THREE.ColorManagement.enabled = false;
    } else {
      THREE.ColorManagement.enabled = true;
    }
    this.renderer.outputColorSpace = THREE.LinearSRGBColorSpace;

    (window as any).renderer = this.renderer;
    // const ext = renderer.getContext().getExtension('WEBGL_compressed_texture_s3tc');
    const gl = this.renderer.getContext();
    const fragDerivExt = gl.getExtension('OES_standard_derivatives');
    if (fragDerivExt) {
      this.renderer.getContext().hint(fragDerivExt.FRAGMENT_SHADER_DERIVATIVE_HINT_OES, gl.NICEST);
    }
    this.renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
    this.renderer.setSize(window.innerWidth, window.innerHeight);
    this.renderer.shadowMap.enabled = true;
    // this.renderer.shadowMap.type = THREE.VSMShadowMap;
    this.renderer.shadowMap.type = THREE.PCFShadowMap;
  };

  /** Gizmo overlay on top of what was just drawn. Routed through an MSAA target so gizmo edges
   *  get AA — the main pipeline's SMAA pass runs before this and never sees the overlay scene. */
  public renderOverlay = () => {
    if (this.overlayScene.children.length === 0) {
      return;
    }
    this.overlayRenderer ??= new OverlayMSAARenderer(this.renderer);
    this.overlayRenderer.render(this.overlayScene, this.camera);
  };

  /** Split from `presentFrame` so a frame can be staged and inspected without being drawn. */
  public stageFrame = (deltaTime: number, curTimeSeconds: number) => {
    this.stats?.begin();
    updateAaPixelScale(
      this.camera,
      this.renderer,
      this.orbitControls ? this.camera.position.distanceTo(this.orbitControls.target) : undefined
    );
    this.beforeRenderCbs.forEach(({ cb }) => cb(curTimeSeconds, deltaTime));
  };

  public presentFrame = (deltaTime: number, curTimeSeconds: number) => {
    if (!this.renderOverride) {
      this.renderer.render(this.scene, this.camera);
      this.renderOverlay();
    } else if (this.renderOverride(deltaTime) !== false) {
      this.renderOverlay();
    }

    this.afterRenderCbs.forEach(cb => cb(curTimeSeconds, deltaTime));

    this.stats?.update();
  };

  private renderFrame = (deltaTime: number, curTimeSeconds: number) => {
    this.stageFrame(deltaTime, curTimeSeconds);
    this.presentFrame(deltaTime, curTimeSeconds);
  };

  public animate = () => {
    // This handle has fired, so it is no longer cancellable. `loopRunning` — not the handle —
    // is what `startAnimationLoop` guards on, so a render callback that calls `invalidate()`
    // mid-frame can't slip past it and stack a second rAF chain.
    this.animateHandle = 0;
    let stop = false;
    try {
      if (this.isBlurred || this.paused.current) {
        if (this.frameGovernor) {
          this.stats?.setTier('paused');
          stop = true;
        }
        return;
      }

      if (this.captureFrozen) {
        stop = true;
        return;
      }

      const deltaTime = this.clock.update().getDelta();
      const curTimeSeconds = this.clock.getElapsed();

      if (this.frameGovernor) {
        // Clamped only here: a governed loop can idle for seconds at a time and blow up any
        // consumer that integrates the delta. Ungoverned scenes keep their original timing,
        // where a long frame is a genuine stall the physics step needs to see.
        stop = !this.frameGovernor.tick(Math.min(deltaTime, MAX_FRAME_DELTA_SECONDS), curTimeSeconds);
        return;
      }

      this.renderFrame(deltaTime, curTimeSeconds);
    } finally {
      // A throw leaves `stop` false and re-arms, so one bad frame doesn't kill the loop. The
      // `loopRunning` check keeps a mid-frame `stopAnimationLoop` stopped instead of silently
      // re-armed, which would let a later start stack a second rAF chain.
      if (stop) {
        this.loopRunning = false;
      } else if (this.loopRunning) {
        this.animateHandle = requestAnimationFrame(this.animate);
      }
    }
  };

  /**
   * On-demand rendering: present only when the scene actually changed. Editor scenes only —
   * see `FrameGovernor`.
   */
  public enableFrameGovernor = (): FrameGovernor => {
    this.frameGovernor ??= new FrameGovernor(this);
    return this.frameGovernor;
  };

  public invalidate = () => this.frameGovernor?.invalidate();

  /** True when something other than the governor is holding the loop down. */
  public get loopBlocked(): boolean {
    return this.isBlurred || this.paused.current || this.captureFrozen || this.isDestroyed;
  }

  public startAnimationLoop = () => {
    if (this.loopRunning || this.isDestroyed || this.captureFrozen) {
      return;
    }
    this.loopRunning = true;
    // Skips the idle gap so the resumed frame doesn't see a multi-second delta.
    this.clock.update();
    this.animateHandle = requestAnimationFrame(this.animate);
  };

  public stopAnimationLoop = () => {
    this.loopRunning = false;
    if (this.animateHandle) {
      cancelAnimationFrame(this.animateHandle);
      this.animateHandle = 0;
    }
  };

  public captureFreeze = () => {
    this.captureElapsedSeconds = 0;
    if (this.captureFrozen) {
      return;
    }
    this.captureFrozen = true;
    this.stopAnimationLoop();
    console.info('[vizCapture] render loop frozen — call vizCapture.frame() to render one frame');
  };

  public captureFrame = (deltaTimeSeconds = 1 / 60) => {
    if (!this.captureFrozen) {
      console.warn('[vizCapture] not frozen — call vizCapture.freeze() first');
      return;
    }
    this.captureElapsedSeconds += deltaTimeSeconds;
    const curTimeSeconds = this.clock.elapsed + this.captureElapsedSeconds;
    this.renderFrame(deltaTimeSeconds, curTimeSeconds);
    this.renderer.getContext().flush();
    console.info('[vizCapture] rendered one frame');
  };

  public captureResume = () => {
    if (!this.captureFrozen) {
      return;
    }
    this.captureFrozen = false;
    this.startAnimationLoop();
    console.info('[vizCapture] render loop resumed');
  };

  private onWindowResize = () => {
    if (this.camera instanceof THREE.PerspectiveCamera) {
      this.camera.aspect = window.innerWidth / window.innerHeight;
    }
    this.camera.updateProjectionMatrix();

    this.renderer.setSize(window.innerWidth, window.innerHeight);

    this.resizeCbs.forEach(cb => cb());
    this.invalidate();
  };

  /**
   * Swaps the active scene camera (e.g. perspective↔orthographic), preserving transform and
   * re-pointing the orbit controls and every postprocessing pass at the new camera.
   */
  public setCamera = (camera: THREE.PerspectiveCamera | THREE.OrthographicCamera) => {
    const prev = this.camera;
    camera.position.copy(prev.position);
    camera.quaternion.copy(prev.quaternion);
    camera.up.copy(prev.up);
    camera.rotation.order = 'YXZ';
    camera.matrixAutoUpdate = true;
    camera.updateProjectionMatrix();
    camera.updateMatrixWorld();
    this.camera = camera;
    if (this.orbitControls) {
      this.orbitControls.object = camera;
      this.orbitControls.update();
    }
    this.postprocessingController?.setCamera?.(camera);
  };

  public callPopup = (screen: PopupScreenFocus) => {
    this.paused.update(p => !p);
    this.popupCalled.set(screen);
  };

  public setRenderOverride = (cb: RenderOverride | null, clearPostprocessingController = true) => {
    this.renderOverride = cb;
    if (clearPostprocessingController) {
      this.postprocessingController = null;
    }
  };

  public registerResizeCb = (cb: () => void) => this.resizeCbs.push(cb);

  public registerDistanceMaterialSwap = (
    mesh: THREE.Mesh,
    replacementMat: THREE.Material,
    distance = 150
  ) => {
    const baseMat = mesh.material;
    if (!baseMat || Array.isArray(baseMat)) {
      throw new Error('Mesh must have a single material');
    }
    this.distanceSwapEntries.push({ mesh, baseMat, replacementMat, distance });
  };

  /**
   * @param extraEndTimeSeconds amount of time the view mode will remain at its final value before
   * the `onComplete` callback is called
   */
  public startViewModeInterpolation = (
    interpolationState: ViewModeInterpolationState,
    easingFnType: EasingFnType = EasingFnType.Linear,
    onComplete?: () => void,
    extraEndTimeSeconds = 0
  ) => {
    if (this.viewModeInterpolationState) {
      throw new Error('Already interpolating view mode');
    }
    this.viewModeInterpolationState = interpolationState;

    const easingFn = buildEasingFn(easingFnType);

    const cb = async (curTimeSeconds: number) => {
      const elapsed = curTimeSeconds - this.viewModeInterpolationState!.startTimeSecs;
      const t = easingFn(clamp(elapsed / this.viewModeInterpolationState!.durationSecs, 0, 1));

      const cameraPos = this.viewModeInterpolationState!.startCameraPos.clone().lerp(
        this.viewModeInterpolationState!.endCameraPos,
        t
      );
      // TODO: interpolate this properly taking into account angle wrapping
      const cameraRot = new THREE.Euler(
        mix(
          this.viewModeInterpolationState!.startCameraRot.x,
          this.viewModeInterpolationState!.endCameraRot.x,
          t
        ),
        mix(
          this.viewModeInterpolationState!.startCameraRot.y,
          this.viewModeInterpolationState!.endCameraRot.y,
          t
        ),
        mix(
          this.viewModeInterpolationState!.startCameraRot.z,
          this.viewModeInterpolationState!.endCameraRot.z,
          t
        ),
        'YXZ'
      );
      this.camera.position.copy(cameraPos);
      this.camera.rotation.copy(cameraRot);
      (this.camera as THREE.PerspectiveCamera).fov = mix(
        this.viewModeInterpolationState!.startCameraFov,
        this.viewModeInterpolationState!.endCameraFov,
        t
      );
      this.camera.updateProjectionMatrix();

      if (t >= 1) {
        if (extraEndTimeSeconds) {
          await delay(extraEndTimeSeconds * 1_000);
        }

        this.controlState.cameraControlEnabled = true;
        this.controlState.movementEnabled = true;
        this.viewModeInterpolationState = null;
        onComplete?.();
        this.unregisterBeforeRenderCb(cb);
      }
    };
    this.registerBeforeRenderCb(cb);
  };

  public setViewMode = (
    newViewMode: ViewMode,
    easingFnType: EasingFnType = EasingFnType.Linear,
    transitionTimeSeconds = 0
  ): Promise<void> => {
    if (this.sceneConf.viewMode!.type === 'orbit' || newViewMode.type === 'orbit') {
      throw new Error('Switching to/from orbit mode dynamically is not supported');
    }

    let onComplete: () => void;
    const completePromise = new Promise<void>(resolve => {
      onComplete = resolve;
    });

    if (this.viewModeInterpolationState) {
      console.error('Already interpolating view mode');
      return Promise.resolve();
    }

    const playerPos = this.fpCtx!.playerStateGetters.getPlayerPos();
    const playerFeetPos = new THREE.Vector3(playerPos[0], playerPos[1], playerPos[2]);
    const playerEyePos = playerFeetPos.clone();
    playerEyePos.y += 0.5 * this.fpCtx!.playerColliderHeight;

    let endCameraPos: THREE.Vector3;
    let endCameraRot: THREE.Euler;
    let endFOV: number;

    if (newViewMode.type === 'firstPerson' || newViewMode.type === 'thirdPerson') {
      // For top-down to first person view transitions, the existing camera orientation doesn't
      // map to a meaningful FP look direction, so we use a default
      let overrideAngles: { phi: number; theta: number } | undefined;
      if (newViewMode.type === 'firstPerson' && this.sceneConf.viewMode!.type === 'top-down') {
        overrideAngles = { phi: Math.PI / 2, theta: Math.PI };
      }

      this.cameraController!.configure(newViewMode, overrideAngles);
      endCameraPos = this.cameraController!.computeIdealCameraPos(playerEyePos);
      endCameraRot = this.cameraController!.computeLookRotation();
      endFOV = this.cameraController!.currentFOV;

      // Warm the DoubleSide+BackSide program variants before the transition completes so
      // the first occlusion event in third person doesn't trigger a shader-compile hitch.
      if (newViewMode.type === 'thirdPerson' && this.sceneConf.viewMode!.type !== 'thirdPerson') {
        precompileOcclusionShaderVariants(this.scene, this.renderer, this.camera);
      }
    } else if (newViewMode.type === 'top-down') {
      this.cameraController?.deactivate();
      endCameraPos = this.fpCtx!.computeTopDownCameraPos(playerFeetPos.clone(), newViewMode);
      endCameraRot = (newViewMode.cameraRotation ?? DefaultTopDownCameraRotation).clone();
      endFOV = newViewMode.cameraFOV ?? DefaultTopDownCameraFOV;
    } else {
      throw new Error(`Unsupported dynamic view mode: ${(newViewMode as any).type}`);
    }

    if (transitionTimeSeconds === 0) {
      this.sceneConf.viewMode = newViewMode;
      (this.camera as THREE.PerspectiveCamera).fov = endFOV;
      this.camera.updateProjectionMatrix();
      return Promise.resolve();
    }

    // movement + camera controls are disabled during the transition period
    this.controlState.cameraControlEnabled = false;
    this.controlState.movementEnabled = false;

    this.startViewModeInterpolation(
      {
        durationSecs: transitionTimeSeconds,
        startTimeSecs: this.clock.getElapsed(),
        startCameraPos: this.camera.position.clone(),
        startCameraRot: this.camera.rotation.clone(),
        startCameraFov: (this.camera as THREE.PerspectiveCamera).fov,
        endCameraPos,
        endCameraRot,
        endCameraFov: endFOV,
      },
      easingFnType,
      () => {
        this.sceneConf.viewMode = newViewMode;
        onComplete();
      }
    );

    return completePromise;
  };

  public setSpawnPos = (pos: THREE.Vector3, rot: THREE.Vector3) => {
    this.spawnPos = { pos, rot };
  };

  public setStatsEnabled = (statsEnabled: boolean) => {
    if (!!statsEnabled === !!this.stats) {
      return;
    }

    if (statsEnabled) {
      this.stats = new VizStats();
      this.stats.dom.style.position = 'absolute';
      this.stats.dom.style.top = '0px';
      this.stats.dom.id = 'viz-stats';
      this.stats.setTier(this.loopBlocked ? 'paused' : (this.frameGovernor?.currentTier ?? 'render'));

      const container = this.renderer.domElement.parentElement;
      if (!container) {
        console.error('canvas not attached to DOM; cannot add stats element');
        return;
      }
      container.appendChild(this.stats.dom);
    } else if (this.stats) {
      this.stats.dom.remove();
      this.stats = null;
    }
  };

  private maybePauseViz = () => {
    if (!this.paused.current && !this.isBlurred) {
      return;
    }

    this.pausedElapsed ??= this.clock.elapsed;
  };

  public maybeResumeViz = async (forceLock = false) => {
    if (this.paused.current || this.isBlurred) {
      return;
    }

    if (this.pausedElapsed !== null) {
      this.clock.reset().elapsed = this.pausedElapsed;
      this.pausedElapsed = null;
    }
    this.startAnimationLoop();

    if (forceLock) {
      this.didManuallyLockPointer = true;
    }

    if (
      (this.viewMode.type === 'firstPerson' ||
        this.viewMode.type === 'top-down' ||
        this.viewMode.type === 'thirdPerson') &&
      !document.pointerLockElement &&
      this.controlState.cameraControlEnabled &&
      this.didManuallyLockPointer
    ) {
      await this.requestPointerLock();
    }
  };

  private onBlur = () => {
    this.isBlurred = true;
    this.keyStates['Mouse0'] = false;
    this.maybePauseViz();
  };

  private onFocus = () => {
    this.isBlurred = false;
    this.maybeResumeViz();
  };

  private handleKeyDown = (evt: KeyboardEvent) => {
    const target = evt.target;
    const isInputLikeTarget =
      target instanceof HTMLInputElement ||
      target instanceof HTMLTextAreaElement ||
      (target instanceof HTMLElement &&
        (target.isContentEditable || target.getAttribute('role') === 'textbox'));

    if (!this.inlineConsole?.isOpen) {
      this.keyStates[evt.code] = true;
    }

    if (isInputLikeTarget) {
      return;
    }

    const key = `${evt.ctrlKey ? 'ctrl+' : ''}${evt.shiftKey ? 'shift+' : ''}${evt.key.toLowerCase()}`;

    // Dispatch scene-level shortcuts first so they can preventDefault() to
    // claim a key — that's how a scene's Escape handler suppresses pause.
    this.customKeyEventMap.get(key)?.(evt);

    if (evt.code === 'Escape' && this.controlState.cameraControlEnabled && !evt.defaultPrevented) {
      this.paused.update(p => !p);
      if (this.paused.current) {
        this.maybePauseViz();
      } else {
        this.maybeResumeViz();
      }
    }
  };

  private handleKeyUp = (evt: KeyboardEvent) => {
    if (!this.inlineConsole?.isOpen) {
      this.keyStates[evt.code] = false;
    }
  };

  private handleMouseDown = async (evt: MouseEvent) => {
    if (evt.button === 0 && !this.inlineConsole?.isOpen) {
      this.keyStates['Mouse0'] = true;
    }

    if (
      (this.viewMode.type === 'firstPerson' ||
        this.viewMode.type === 'top-down' ||
        this.viewMode.type === 'thirdPerson') &&
      !this.paused.current &&
      this.controlState.cameraControlEnabled
    ) {
      this.didManuallyLockPointer = true;
      await this.requestPointerLock();
    }
  };

  private handleMouseUp = (evt: MouseEvent) => {
    if (evt.button === 0) {
      this.keyStates['Mouse0'] = false;
    }
  };

  private handlePointerLockChange = (_evt: Event) => {
    this.pointerLockRequestInFlight = false;
    if (this.isBlurred || !this.controlState.cameraControlEnabled) {
      return;
    }
    this.paused.set(!document.pointerLockElement);
  };

  private isBenignPointerLockError(err: unknown): boolean {
    return (
      err instanceof Error &&
      (err.name === 'NotAllowedError' ||
        err.name === 'WrongDocumentError' ||
        err.name === 'InUseAttributeError' ||
        err.name === 'InvalidStateError')
    );
  }

  private canRequestPointerLock(): boolean {
    return (
      typeof document !== 'undefined' &&
      document.visibilityState === 'visible' &&
      document.hasFocus() &&
      !!document.body &&
      document.body.isConnected &&
      typeof document.body.requestPointerLock === 'function'
    );
  }

  private async requestPointerLock() {
    if (document.pointerLockElement || this.pointerLockRequestInFlight || !this.canRequestPointerLock()) {
      return;
    }

    this.pointerLockRequestInFlight = true;
    try {
      // `unadjustedMovement` is needed to bypass mouse acceleration and prevent bad inputs
      // that happen in some cases when using high polling rate mice or something like that
      await document.body.requestPointerLock({ unadjustedMovement: true });
    } catch (err) {
      if (err instanceof Error && err.name === 'NotSupportedError') {
        try {
          await document.body.requestPointerLock();
        } catch (fallbackErr) {
          if (!this.isBenignPointerLockError(fallbackErr)) {
            console.error('Failed to get pointer lock: ', fallbackErr);
          }
        }
      } else if (!this.isBenignPointerLockError(err)) {
        console.error('Failed to get pointer lock: ', err);
      }
    } finally {
      this.pointerLockRequestInFlight = false;
    }
  }

  private handlePauseStateChange = (paused: boolean) => {
    if (this.lastPauseState === paused) {
      return;
    }

    if (this.lastPauseState === null) {
      this.lastPauseState = paused;
    } else {
      this.recordPauseStateTransition(paused);
      this.lastPauseState = paused;
    }

    if (paused) {
      this.maybePauseViz();
    } else {
      this.maybeResumeViz();
    }
  };

  private recordPauseStateTransition = (paused: boolean) => {
    const fpCtx = this.fpCtx;
    if (!fpCtx || fpCtx.isReplayActive) {
      return;
    }

    if (paused) {
      fpCtx.flightRecorder.recordEvent(RecorderEventType.Pause);
      return;
    }

    fpCtx.flightRecorder.recordEvent(RecorderEventType.Unpause);
  };

  public initEventHandlers = () => {
    window.addEventListener('blur', this.onBlur);
    window.addEventListener('focus', this.onFocus);
    window.addEventListener('keydown', this.handleKeyDown);
    window.addEventListener('keyup', this.handleKeyUp);
    document.addEventListener('pointerlockchange', this.handlePointerLockChange);
    document.addEventListener('mousedown', this.handleMouseDown);
    document.addEventListener('mouseup', this.handleMouseUp);
    this.unsubscribePauseStateChange = this.paused.subscribe(paused => {
      this.handlePauseStateChange(paused);
      this.sfxManager.setPaused(paused);
    });

    if (this.sceneConf.customControlsEntries) {
      for (const { key, action } of this.sceneConf.customControlsEntries) {
        this.customKeyEventMap.set(key, action);
      }
    }
  };

  private deregisterEventHandlers = () => {
    window.removeEventListener('blur', this.onBlur);
    window.removeEventListener('focus', this.onFocus);
    window.removeEventListener('keydown', this.handleKeyDown);
    window.removeEventListener('keyup', this.handleKeyUp);
    document.removeEventListener('pointerlockchange', this.handlePointerLockChange);
    document.removeEventListener('mousedown', this.handleMouseDown);
    document.removeEventListener('mouseup', this.handleMouseUp);
    this.unsubscribePauseStateChange?.();
  };

  public respawnPlayer = () => {
    this.fpCtx?.teleportPlayer(this.spawnPos.pos, this.spawnPos.rot);
    this.onRespawnCBs.forEach(cb => cb());
  };

  public registerOnRespawnCb = (cb: () => void) => this.onRespawnCBs.push(cb);
  public unregisterOnRespawnCb = (cb: () => void) => {
    const idx = this.onRespawnCBs.indexOf(cb);
    if (idx !== -1) {
      this.onRespawnCBs.splice(idx, 1);
    }
  };

  /**
   *
   * @param cb
   * @param priority the lower the priority, the earlier the callback will be called.  Defaults to 0 if not set.
   * @returns
   */
  public registerBeforeRenderCb = (
    cb: (curTimeSeconds: number, tDiffSeconds: number) => void,
    priority: number = 1
  ) => {
    this.beforeRenderCbs.push({ cb, priority });
    // sort to maintain priority order
    this.beforeRenderCbs.sort((a, b) => {
      return a.priority - b.priority;
    });
  };

  public unregisterBeforeRenderCb = (cb: (curTimeSeconds: number, tDiffSeconds: number) => void) => {
    const idx = this.beforeRenderCbs.findIndex(entry => entry.cb === cb);
    if (idx !== -1) {
      this.beforeRenderCbs.splice(idx, 1);
    }
  };

  public registerAfterRenderCb = (cb: (curTimeSeconds: number, tDiffSeconds: number) => void) =>
    this.afterRenderCbs.push(cb);
  public unregisterAfterRenderCb = (cb: (curTimeSeconds: number, tDiffSeconds: number) => void) => {
    const idx = this.afterRenderCbs.indexOf(cb);
    if (idx !== -1) {
      this.afterRenderCbs.splice(idx, 1);
    }
  };

  public registerPhysicsStartupBarrier = (barrier: Promise<unknown>) => {
    if (this.physicsStartupBarriersResolved) {
      console.error(
        'registerPhysicsStartupBarrier called after physics startup barriers have already been resolved; this barrier will be ignored.'
      );
      return;
    }
    this.physicsStartupBarrierCount += 1;
    Promise.resolve(barrier).then(
      () => {
        this.physicsStartupBarrierCount -= 1;
        if (this.physicsStartupBarrierCount === 0) {
          this.resolvePhysicsStartupBarriers();
        }
      },
      err => {
        this.physicsStartupBarrierCount -= 1;
        if (this.physicsStartupBarrierCount === 0) {
          this.resolvePhysicsStartupBarriers();
        }
        throw err;
      }
    );
  };

  public awaitPhysicsStartupBarriers = (): Promise<void> => {
    if (this.physicsStartupBarrierCount === 0) {
      if (this.fpCtx) {
        // physics is already initialized and no barriers, so we can resolve immediately
        this.resolvePhysicsStartupBarriers();
        return this.physicsStartupBarriersPromise;
      } else {
        // we have to wait for the physics engine to be loaded anyway, so wait for that and then
        // await any barriers that might be registered in the meantime
        return new Promise<void>(resolve =>
          this.collisionWorldLoadedCbs.push(() => this.awaitPhysicsStartupBarriers().then(() => resolve()))
        );
      }
    }
    return this.physicsStartupBarriersPromise;
  };

  public registerDestroyedCb = (cb: () => void) => this.onDestroyedCbs.push(cb);

  /**
   * Shared `GeoscriptExecutor` (worker hosting the geoscript runtime + Manifold).
   * Used both by level-def loading (for geoscript/csg asset resolution) and by legacy
   * `addConvexHullMesh` (for one-shot hull computation via Manifold).
   *
   * May be seeded via {@link seedGeoscriptExecutor} with a caller-owned instance — in
   * that case the seed is reused and the seed's owner is responsible for termination.
   * Otherwise a worker is lazy-spawned on first request and torn down on viz destroy.
   */
  private geoscriptExecutor: GeoscriptExecutor | null = null;
  public seedGeoscriptExecutor = (executor: GeoscriptExecutor) => {
    this.geoscriptExecutor = executor;
  };
  public getGeoscriptExecutor = (): GeoscriptExecutor => {
    if (!this.geoscriptExecutor) {
      const executor = new GeoscriptExecutor();
      this.geoscriptExecutor = executor;
      // Only auto-spawned executors are owned by Viz; seeded ones are terminated by
      // their original owner.
      this.registerDestroyedCb(() => executor.terminate());
    }
    return this.geoscriptExecutor;
  };

  public get destroyed() {
    return this.isDestroyed;
  }

  public get viewMode() {
    return this.sceneConf.viewMode!;
  }

  public destroy = () => {
    if (this.isDestroyed) {
      console.error('Tried to destroy already destroyed viz');
    }
    this.isDestroyed = true;

    if ((window as any).recordPos) {
      (window as any).lastPos = (window as any).recordPos();
    }

    this.stopAnimationLoop();
    this.frameGovernor?.dispose();
    this.frameGovernor = null;

    window.removeEventListener('resize', this.onWindowResize);
    this.viewportResizeObserver?.disconnect();
    this.viewportResizeObserver = null;

    this.overlayRenderer?.dispose();
    this.overlayRenderer = null;
    this.renderer.dispose();
    this.beforeRenderCbs.length = 0;
    this.afterRenderCbs.length = 0;
    this.resizeCbs.length = 0;
    this.collisionWorldLoadedCbs.length = 0;
    this.distanceSwapEntries.length = 0;
    this.renderOverride = null;

    this.deregisterEventHandlers();
    this.cameraController?.destroy();

    for (const cb of this.onDestroyedCbs) {
      cb();
    }
    this.particleSystems.length = 0;

    this.scene.traverse(o => {
      if (o instanceof THREE.Mesh) {
        o.geometry?.dispose();
        if (Array.isArray(o.material)) {
          o.material.forEach(m => m.dispose());
        } else {
          o.material?.dispose();
        }
        if (this.fpCtx) {
          clearPhysicsBinding(o, this.fpCtx);
        }
      }
    });

    this.inlineConsole?.destroy();

    console.clear();

    this.fpCtx?.destroy();
  };
}

interface InitVizArgs {
  paused: TransparentWritable<boolean>;
  popUpCalled: TransparentWritable<PopupScreenFocus>;
  sceneName?: string;
  vizCb: (viz: Viz, vizConfig: TransparentWritable<Conf.VizConfig>, sceneConf: SceneConfig) => void;
  userData?: any;
  sceneDef: SceneDef;
  /**
   * Optional pre-spawned geoscript executor.  Owned by the caller, constructed
   * at component mount so the worker boot + wasm fetches overlap with GLTF
   * loading and renderer setup.
   */
  geoscriptExecutor?: GeoscriptExecutor;
}

/**
 * This is the main entrypoint for the application.  It loads the specified scene and configures the
 * engine based on its configuration.
 *
 * It also initializes the core of the engine (including functionality like input handling, physics,
 * and audio) and sets up the rendering loop.
 */
export const initViz = (
  container: HTMLElement,
  {
    paused,
    popUpCalled,
    sceneName: providedSceneName = Conf.DefaultSceneName,
    vizCb,
    userData,
    sceneDef,
    geoscriptExecutor,
  }: InitVizArgs
) => {
  // start loading some critical async deps as early as possible
  if (sceneDef.physics !== false) {
    preFetchFlightRecorderWasm();
    getAmmoJS();
  }

  initSentry();

  const {
    sceneName,
    sceneLoader: getSceneLoader,
    gltfName: providedGLTFName,
    extension = 'gltf',
    useSceneDef = false,
  } = sceneDef;
  const useLevelDef = useSceneDef;
  const gltfName = providedGLTFName === undefined ? 'dream' : providedGLTFName;

  const vizConfP = Conf.getVizConfig();
  const sceneLoaderP = getSceneLoader();

  const viz = new Viz(paused, popUpCalled, sceneDef, providedSceneName);
  (window as any).viz = viz;
  const settleCapture = isCapture ? initCapture(viz) : (_init: Promise<void>) => {};
  (window as any).THREE = THREE;

  container.appendChild(viz.renderer.domElement);

  viz.clock.reset();
  setTimeout(() => viz.startAnimationLoop(), 0);

  const gltfLoadedCB = async (gltf: { scenes: THREE.Group[] }) => {
    providedSceneName = providedSceneName.toLowerCase();

    const scene = sceneName
      ? gltf.scenes.find(scene => scene.name.toLowerCase() === sceneName.toLowerCase()) || new THREE.Group()
      : new THREE.Group();

    const vizConfig = await vizConfP;
    if (viz.destroyed) {
      return;
    }
    viz.vizConfig = vizConfig;
    applyGraphicsSettings(viz, vizConfig.current.graphics);

    if (geoscriptExecutor) {
      viz.seedGeoscriptExecutor(geoscriptExecutor);
    }
    // Must run before `loadLevelDef`, which sets globals that outlive into the new scene.
    resetCustomShaderGlobals();
    if (useSceneDef) {
      // TODO: would be ideal to start this before we even load the glTF.  Could update the level def loading
      // code to accept the asset library glTF as a promise and just await it where needed.
      viz.levelLoadHandle = loadLevelDef(
        viz,
        scene,
        userData as LevelDef,
        vizConfig.current.graphics.quality
      );
    }
    applyAudioSettings(vizConfig.current.audio);
    const sceneLoader = await sceneLoaderP;
    const sceneConf = {
      ...buildDefaultSceneConfig(),
      ...((await sceneLoader(viz, scene, vizConfig.current, userData)) ?? {}),
    };
    if (viz.destroyed) {
      return;
    }
    viz.sceneConf = sceneConf;
    viz.scene.traverse(o => {
      const s = (o as THREE.Light & { shadow?: THREE.LightShadow }).shadow;
      if (s?.radius === 1) s.radius = PcfSoftShadowRadius;
    });
    if (sceneConf.camera) {
      const cam = viz.camera as THREE.PerspectiveCamera;
      cam.near = sceneConf.camera.near ?? cam.near;
      cam.far = sceneConf.camera.far ?? cam.far;
      cam.updateProjectionMatrix();
    }
    const rawSpawnPos = sceneConf.locations[sceneConf.spawnLocation];
    viz.spawnPos = {
      pos: Array.isArray(rawSpawnPos.pos)
        ? new THREE.Vector3(rawSpawnPos.pos[0], rawSpawnPos.pos[1], rawSpawnPos.pos[2])
        : rawSpawnPos.pos,
      rot: Array.isArray(rawSpawnPos.rot)
        ? new THREE.Vector3(rawSpawnPos.rot[0], rawSpawnPos.rot[1], rawSpawnPos.rot[2])
        : rawSpawnPos.rot,
    };
    vizCb(viz, vizConfig, sceneConf);

    if (sceneConf.viewMode.type === 'top-down') {
      (viz.camera as THREE.PerspectiveCamera).fov = sceneConf.viewMode.cameraFOV ?? DefaultTopDownCameraFOV;
      viz.camera.updateProjectionMatrix();
    }
    // FP and TP FOV is managed by the CameraController (created in BulletPhysics init)

    if (sceneConf.renderOverride) {
      viz.setRenderOverride(sceneConf.renderOverride);
    }

    (window as any).locations = () => Object.keys(sceneConf.locations);
    (window as any).exportScene = () =>
      import('./helpers/gltfExport').then(({ exportScene }) => exportScene(viz.scene));

    if (sceneConf.enableInventory) {
      // TODO: set up inventory CBs
    }

    // these rely on `sceneConf` being set, so we initialize them here rather than when `Viz` is constructed
    viz.initEventHandlers();

    viz.sfxManager.setConfig(mergeDeep(buildDefaultSfxConfig(), sceneConf.sfx ?? {}));
    viz.sfxManager.setVizConfig(vizConfig);

    viz.registerAfterRenderCb((curTimeSeconds, tDiffSeconds) =>
      viz.sfxManager.tick(tDiffSeconds, curTimeSeconds)
    );

    if (
      sceneConf.viewMode.type === 'firstPerson' ||
      sceneConf.viewMode.type === 'top-down' ||
      sceneConf.viewMode.type === 'thirdPerson'
    ) {
      const initialSpawnPos = (window as any).lastPos
        ? (() => {
            try {
              const lastPos = JSON.parse((window as any).lastPos);
              return {
                pos: new THREE.Vector3(lastPos.pos[0], lastPos.pos[1], lastPos.pos[2]),
                rot: new THREE.Vector3(lastPos.rot[0], lastPos.rot[1], lastPos.rot[2]),
              };
            } catch (err) {
              console.warn('Failed to parse lastPos', (window as any).lastPos, err);
              return viz.spawnPos;
            }
          })()
        : viz.spawnPos;

      if (sceneConf.viewMode.type === 'firstPerson') {
        viz.camera.rotation.setFromVector3(initialSpawnPos.rot, 'YXZ');
      } else if (sceneConf.viewMode.type === 'top-down') {
        // camera looks towards negative Y.  negative X is left, negative Z is down
        viz.camera.rotation.copy(sceneConf.viewMode.cameraRotation ?? DefaultTopDownCameraRotation);
      } else if (sceneConf.viewMode.type === 'thirdPerson') {
        // camera rotation will be set on the first tick via camera.lookAt(); nothing to do here
      } else {
        sceneConf.viewMode satisfies never;
        throw new Error(`Unhandled view mode: ${(sceneConf.viewMode as any).type}`);
      }

      const Ammo = await getAmmoJS();
      if (viz.destroyed) {
        return;
      }
      viz.fpCtx = new BulletPhysics({ viz, Ammo, initialSpawnPos });
    } else if (sceneConf.viewMode.type === 'orbit') {
      setupOrbitControls(
        viz.renderer.domElement,
        viz.camera,
        sceneConf.viewMode.pos,
        sceneConf.viewMode.target
      ).then(controls => {
        viz.orbitControls = controls;
      });
    }

    if (!useLevelDef) {
      // Legacy mode: the gltf group is the scene; add it wholesale and auto-traverse for physics + shadows.
      viz.scene.add(scene);
    }

    let vOffset = 0;
    const mountedElements: any[] = [];
    if (sceneConf.debugPos) {
      vOffset += 24;
      mountedElements.push(initPosDebugger(viz, container, 0));
    }
    if (sceneConf.debugCamera) {
      vOffset += 24;
      mountedElements.push(initEulerDebugger(viz, container, vOffset));
    }
    if (sceneConf.debugTarget) {
      vOffset += 24;
      mountedElements.push(initTargetDebugger(viz, container, vOffset));
    }
    if (sceneConf.debugPlayerKinematics) {
      vOffset += 24;
      mountedElements.push(initPlayerKinematicsDebugger(viz, container, vOffset));
    }

    viz.registerDestroyedCb(() => {
      for (const elem of mountedElements) {
        if (elem instanceof HTMLElement) {
          elem.remove();
        } else {
          unmount(elem);
        }
      }
    });

    if (viz.fpCtx) {
      if (!useLevelDef) {
        // Legacy mode: auto-register physics for all meshes in the gltf scene group.
        const traverseCollidable = function (obj: THREE.Object3D, cb: (obj: THREE.Object3D) => void) {
          if (obj.name.includes('nocollide') || obj.name.endsWith('far') || obj.userData.nocollide) {
            return;
          }

          cb(obj);

          const children = obj.children;

          for (let i = 0, l = children.length; i < l; i++) {
            traverseCollidable(children[i], cb);
          }
        };

        const traverseCb = (obj: THREE.Object3D) => {
          const children = obj.children;
          obj.children = [];
          if (obj instanceof THREE.Mesh) {
            if (obj.userData.colliderShape === 'convexHull') {
              viz.fpCtx!.addConvexHullMesh(obj);
            } else {
              viz.fpCtx!.addTriMesh(obj);
            }
          }
          obj.children = children;
        };
        traverseCollidable(scene, traverseCb);
      }

      // Ensure flight recorder WASM is loaded before physics starts ticking.
      // This guarantees no subticks are lost at the start of recording.
      viz.registerPhysicsStartupBarrier(
        viz.fpCtx.flightRecorder.init().then(() => {
          viz.fpCtx!.initFlightRecorderHeader();
          // Record initial spawn position so replays know where to teleport the player.
          const sp = viz.spawnPos;
          viz.fpCtx!.flightRecorder.setMetadataString('spawn_pos', `${sp.pos.x},${sp.pos.y},${sp.pos.z}`);
          viz.fpCtx!.flightRecorder.setMetadataString(
            'spawn_rot',
            `${sp.rot?.x ?? 0},${sp.rot?.y ?? 0},${sp.rot?.z ?? 0}`
          );
        })
      );

      // Check for ?playId= query param for generic replay loading.
      // Registered as a startup barrier so physics doesn't start ticking
      // until the replay is loaded and startReplay has been called.
      const replayPlayId = new URLSearchParams(window.location.search).get('playId');
      if (replayPlayId && viz.fpCtx) {
        const fpCtx = viz.fpCtx;
        viz.registerPhysicsStartupBarrier(
          fetchReplayForPlay(replayPlayId)
            .then(async data => {
              if (!data) {
                console.error('Replay not found');
                return;
              }
              const player = new FlightPlayer();
              if (!(await player.load(data))) {
                console.error('Failed to decode replay');
                return;
              }
              fpCtx.startReplay(player);
            })
            .catch(err => console.error('Replay load error:', err))
        );
      }

      for (const cb of viz.collisionWorldLoadedCbs) {
        cb(viz.fpCtx);
      }

      await viz.awaitPhysicsStartupBarriers();
      if (viz.destroyed || !viz.fpCtx) {
        return;
      }

      viz.fpCtx.optimize();
      viz.fpCtx.startMainGameTick();
    }

    if (sceneConf.player?.playerShadow) {
      const { playerShadowParams } = getPlayerShadowUniforms();
      const ps = sceneConf.player.playerShadow;
      playerShadowParams.set(ps.radius, ps.intensity, 0, 0);
    }

    if (sceneConf.player?.mesh) {
      viz.scene.add(sceneConf.player.mesh);
    }
    if (viz.levelLoadHandle?.character) {
      setupPlayerCharacter(viz, viz.levelLoadHandle, sceneConf.player?.character ?? {}).catch(err =>
        console.error('[character] failed to build the player character', err)
      );
    }

    // Warm both shadow-side program variants up front for scenes that can enter third-person —
    // otherwise the first occlusion-triggered DoubleSide flip recompiles every CustomShaderMaterial
    // in the scene and causes a visible hitch.
    if (sceneConf.viewMode.type === 'thirdPerson') {
      precompileOcclusionShaderVariants(viz.scene, viz.renderer, viz.camera);
    }

    if (!useLevelDef) {
      // Legacy mode: auto-set shadow flags from gltf scene userData conventions.
      scene.traverse(child => {
        if (child instanceof THREE.Mesh && !child.name.includes('background')) {
          if (child.userData.noLight) {
            child.castShadow = false;
            child.receiveShadow = false;
          } else {
            child.castShadow = true;
            child.receiveShadow = true;
          }
          if (child.userData.noCastShadow || child.userData.castShadow === false) {
            child.castShadow = false;
          }
          if (child.userData.noReceiveShadow || child.userData.receiveShadow === false) {
            child.receiveShadow = false;
          }
        }
      });
    }

    if (sceneConf.loadingComplete) {
      viz.controlState.movementEnabled = false;

      const overlay = document.createElement('div');
      overlay.style.cssText =
        'position:fixed;inset:0;display:flex;align-items:center;justify-content:center;' +
        'background:rgba(0,0,0,0.55);color:#fff;font:16px monospace;z-index:9999;pointer-events:none;';
      overlay.textContent = 'Loading...';
      container.appendChild(overlay);

      sceneConf.loadingComplete.then(() => {
        viz.controlState.movementEnabled = true;
        overlay.remove();
      });
    }
  };

  if (gltfName) {
    let loader = new GLTFLoader().setPath('/');
    if (sceneDef.needsDraco) {
      const dracoLoader = new DRACOLoader().setDecoderPath(
        'https://www.gstatic.com/draco/versioned/decoders/1.5.6/'
      );
      loader = loader.setDRACOLoader(dracoLoader);
    }

    loader.load(`${gltfName}.${extension}`, gltf => settleCapture(gltfLoadedCB(gltf)));
  } else {
    settleCapture(gltfLoadedCB({ scenes: [] }));
  }

  return {
    destroy() {
      viz.destroy();
    },
  };
};
