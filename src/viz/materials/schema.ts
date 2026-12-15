import { z } from 'zod';

import { isLevelStackTextureKey, isStackHandle } from 'src/geotoy/modules/proceduralHandleFormat';
import {
  MATERIAL_CLASS_NAMES,
  type MaterialClassName,
  type StackIndexSource,
  type VertexAttrType,
} from 'src/viz/shaders/customShader.types';

const Vec2 = z.tuple([z.number(), z.number()]);
const Vec3 = z.tuple([z.number(), z.number(), z.number()]);

// Extract values from the enum→name map as a non-empty tuple for z.enum
const materialClassNameValues = Object.values(MATERIAL_CLASS_NAMES) as [
  MaterialClassName,
  ...MaterialClassName[],
];

export const AmbientDistanceAmpParamsSchema = z.object({
  falloffStartDistance: z.number(),
  falloffEndDistance: z.number(),
  exponent: z.number().optional(),
  ampFactor: z.number(),
});

export const TriplanarMappingParamsJsonSchema = z.object({
  contrastPreservationFactor: z.number().optional(),
  sharpenFactor: z.number().optional(),
});

export const ReverseColorRampParamsSchema = z.object({
  colorA_srgb: Vec3,
  colorB_srgb: Vec3,
  vMin: z.number(),
  vMax: z.number(),
  curveSteepness: z.number(),
  curveOffset: z.number(),
  perpSigma: z.number(),
  baseFallback: z.number(),
  colorSpace: z.enum(['srgb', 'linear']).optional(),
});

/**
 * Serializable form of `CustomUniformDef` (see customShader.types). A `sampler2D` value is a
 * string key into the textures registry (in geotoy-format defs, a direct texture URL).
 * Vector/matrix values are flat number arrays in column-major order (matching THREE's `toArray`).
 */
export const CustomUniformJsonSchema = z.discriminatedUnion('type', [
  z.object({ type: z.literal('float'), value: z.number(), vertex: z.boolean().optional() }),
  z.object({ type: z.literal('sampler2D'), value: z.string(), vertex: z.boolean().optional() }),
  z.object({ type: z.literal('int'), value: z.number().int(), vertex: z.boolean().optional() }),
  z.object({ type: z.literal('vec2'), value: Vec2, vertex: z.boolean().optional() }),
  z.object({ type: z.literal('vec3'), value: Vec3, vertex: z.boolean().optional() }),
  z.object({
    type: z.literal('vec4'),
    value: z.tuple([z.number(), z.number(), z.number(), z.number()]),
    vertex: z.boolean().optional(),
  }),
  z.object({ type: z.literal('mat3'), value: z.array(z.number()).length(9), vertex: z.boolean().optional() }),
  z.object({
    type: z.literal('mat4'),
    value: z.array(z.number()).length(16),
    vertex: z.boolean().optional(),
  }),
]);
export type CustomUniformJson = z.infer<typeof CustomUniformJsonSchema>;

/**
 * Serializable form of `ShaderConstantDef` (see customShader.types). Baked into the fragment GLSL
 * as a `#define`; the material's slot GLSL guards its default with `#ifndef` and a value here
 * overrides it. Compile-time, so usable in const-expressions/array-sizes a uniform can't reach.
 */
export const ShaderConstantJsonSchema = z.discriminatedUnion('type', [
  z.object({ type: z.literal('float'), value: z.number() }),
  z.object({ type: z.literal('int'), value: z.number().int() }),
  z.object({ type: z.literal('bool'), value: z.boolean() }),
  z.object({ type: z.literal('vec2'), value: Vec2 }),
  z.object({ type: z.literal('vec3'), value: Vec3 }),
  z.object({ type: z.literal('vec4'), value: z.tuple([z.number(), z.number(), z.number(), z.number()]) }),
]);
export type ShaderConstantJson = z.infer<typeof ShaderConstantJsonSchema>;

export const ShaderShadersJsonSchema = z.object({
  customVertexFragment: z.string().optional(),
  /** Shared GLSL emitted before all other user shader slots; see `CustomShaderShaders.commonShader`. */
  commonShader: z.string().optional(),
  colorShader: z.string().optional(),
  lightAttenuationShader: z.string().optional(),
  normalShader: z.string().optional(),
  stackIndexShader: z.string().optional(),
  roughnessShader: z.string().optional(),
  roughnessReverseColorRamp: ReverseColorRampParamsSchema.optional(),
  metalnessShader: z.string().optional(),
  metalnessReverseColorRamp: ReverseColorRampParamsSchema.optional(),
  emissiveShader: z.string().optional(),
  iridescenceShader: z.string().optional(),
  iridescenceReverseColorRamp: ReverseColorRampParamsSchema.optional(),
  displacementShader: z.string().optional(),
  includeNoiseShadersVertex: z.boolean().optional(),
  pomHeightShader: z.string().optional(),
  pomNormalShader: z.string().optional(),
  customUniforms: z.record(z.string(), CustomUniformJsonSchema).optional(),
  constants: z.record(z.string(), ShaderConstantJsonSchema).optional(),
});

/**
 * Per-slot facts for every texture-bearing slot on `CustomShaderMatDef.props` — the single
 * source that slot lists, the loaders, the editor picker, and the server texture inliner all
 * derive from. Adding a slot means one entry here plus its `ShaderPropsJsonSchema` field (a
 * tripwire at the bottom of this file enforces the pair).
 *
 * - `srgb`: color data, sampled/decoded as sRGB.
 * - `stacks`: may reference a texture stack (`DataArrayTexture`); other slots reject stacks.
 * - `red`: single-channel heightmap — loaded as RedFormat, trilinear whatever the quality tier.
 * - `noPicker`: not offered by the material editor's texture picker.
 */
export const THREE_BUILTIN_ATTRS = new Set([
  'position',
  'normal',
  'uv',
  'uv1',
  'uv2',
  'uv3',
  'color',
  'tangent',
  'skinIndex',
  'skinWeight',
  'instanceMatrix',
  'instanceColor',
]);

export const TEXTURE_SLOT_META = {
  map: { srgb: true, stacks: true },
  normalMap: { stacks: true },
  roughnessMap: { stacks: true },
  metalnessMap: {},
  emissiveMap: { srgb: true },
  transmissionMap: { noPicker: true },
  clearcoatNormalMap: {},
  clearcoatMap: {},
  clearcoatRoughnessMap: {},
  sheenColorMap: { srgb: true },
  sheenRoughnessMap: {},
  pomHeightMap: { stacks: true, red: true },
  glintMap: {},
} as const satisfies Record<string, { srgb?: true; stacks?: true; red?: true; noPicker?: true }>;

export type TextureSlot = keyof typeof TEXTURE_SLOT_META;
export const TEXTURE_SLOTS = Object.keys(TEXTURE_SLOT_META) as readonly TextureSlot[];
export const STACK_CAPABLE_SLOTS: readonly TextureSlot[] = TEXTURE_SLOTS.filter(
  s => 'stacks' in TEXTURE_SLOT_META[s]
);
/** Slots offered by the material editor's texture picker. */
export type PhysicalMaterialTextureField = {
  [K in TextureSlot]: (typeof TEXTURE_SLOT_META)[K] extends { noPicker: true } ? never : K;
}[TextureSlot];

/** Props holding 0xRRGGBB sRGB color ints. Drives the level-def "#rrggbb" authoring layer
 *  (hex-string input + on-disk round-trip in `colorUtils`/the Raw schemas). */
export const COLOR_PROPS = ['color', 'sheenColor', 'emissive', 'glintColor'] as const;

/**
 * Every GLSL-string slot on `shaders`, in editor-sidebar order — the single source for the
 * shader editor's slot list, the level-def `{ file }` widening + server `.glsl` inliner, and
 * the builder's copy list. `editor` is the sidebar short name (null = not editor-exposed);
 * `pomOnly` slots are listed only while POM is enabled.
 */
export const SHADER_SLOTS = [
  { key: 'colorShader', editor: 'color' },
  { key: 'commonShader', editor: 'common' },
  { key: 'customVertexFragment', editor: null },
  { key: 'lightAttenuationShader', editor: 'lightAttenuation' },
  { key: 'normalShader', editor: null },
  { key: 'stackIndexShader', editor: 'stackIndex' },
  { key: 'roughnessShader', editor: 'roughness' },
  { key: 'metalnessShader', editor: 'metalness' },
  { key: 'emissiveShader', editor: 'emissive' },
  { key: 'iridescenceShader', editor: 'iridescence' },
  { key: 'displacementShader', editor: null },
  { key: 'pomHeightShader', editor: 'pomHeight', pomOnly: true },
  { key: 'pomNormalShader', editor: 'pomNormal', pomOnly: true },
] as const;
export type ShaderSlotKey = (typeof SHADER_SLOTS)[number]['key'];
export const SHADER_SLOT_KEYS = SHADER_SLOTS.map(s => s.key) as readonly ShaderSlotKey[];

/** Serializable CustomShaderProps — texture slots as string keys into textures registry */
export const ShaderPropsJsonSchema = z.object({
  color: z.number().optional(),
  roughness: z.number().optional(),
  metalness: z.number().optional(),
  normalScale: z.number().optional(),
  /** Emissive color (sRGB hex). Multiplied by `emissiveMap` + `emissiveIntensity`; the product
   *  feeds the `emissiveShader` slot. */
  emissive: z.number().optional(),
  emissiveIntensity: z.number().optional(),
  envMapIntensity: z.number().optional(),
  opacity: z.number().optional(),
  alphaTest: z.number().optional(),
  transparent: z.boolean().optional(),
  /** Multiply the base color by the geometry's `color` attribute (linear RGB/RGBA). On by default;
   *  geometries without the attribute are unaffected. `false` ignores the attribute. */
  vertexColors: z.boolean().optional(),
  transmission: z.number().optional(),
  ior: z.number().optional(),
  clearcoat: z.number().optional(),
  clearcoatRoughness: z.number().optional(),
  clearcoatNormalScale: z.number().optional(),
  iridescence: z.number().optional(),
  sheen: z.number().optional(),
  sheenColor: z.number().optional(),
  sheenRoughness: z.number().optional(),
  fogMultiplier: z.number().optional(),
  fogShadowFactor: z.number().optional(),
  ambientLightScale: z.number().optional(),
  mapDisableDistance: z.number().nullable().optional(),
  mapDisableDistanceAxes: z.union([z.literal('xyz'), z.literal('xz')]).optional(),
  mapDisableTransitionThreshold: z.number().optional(),
  side: z.enum(['front', 'back', 'double']).optional(),
  /**
   * Uniform UV scale applied as `uvTransform = Matrix3.makeScale(x, y)`.
   * Shorthand for the most common uvTransform use case.
   */
  uvScale: Vec2.optional(),
  /** Uniform stack-interpolation index t ∈ [0,1]; only meaningful when a texture slot
   *  references a stack. Ignored when `shaders.stackIndexShader` is set. */
  stackIndex: z.number().optional(),
  // texture refs — string keys into textures registry
  map: z.string().optional(),
  normalMap: z.string().optional(),
  roughnessMap: z.string().optional(),
  metalnessMap: z.string().optional(),
  emissiveMap: z.string().optional(),
  transmissionMap: z.string().optional(),
  clearcoatNormalMap: z.string().optional(),
  /** Scales `clearcoat` by the texture's R channel. */
  clearcoatMap: z.string().optional(),
  /** Scales `clearcoatRoughness` by the texture's G channel. */
  clearcoatRoughnessMap: z.string().optional(),
  /** Scales `sheenColor` by the texture's RGB. */
  sheenColorMap: z.string().optional(),
  /** Scales `sheenRoughness` by the texture's G channel (three reads A; G keeps 1-channel textures usable). */
  sheenRoughnessMap: z.string().optional(),
  /** Optional heightmap texture sampled during Parallax Occlusion Mapping. Requires `options.pom`. */
  pomHeightMap: z.string().optional(),
  /** Glint density map (`.r` ∈ [0,1] scales `glintDensity`); requires `options.glints`. */
  glintMap: z.string().optional(),
  /** Glint params (see `src/viz/shaders/glints.ts`); used only with `options.glints`. */
  glintDensity: z.number().optional(),
  glintScale: z.number().optional(),
  glintIntensity: z.number().optional(),
  glintRoughness: z.number().optional(),
  glintSpread: z.number().optional(),
  glintColor: z.number().optional(),
  glintBloom: z.number().optional(),
  // complex but JSON-safe
  ambientDistanceAmp: AmbientDistanceAmpParamsSchema.optional(),
  heightAlpha: z
    .object({
      bottomFade: Vec2.optional(),
      topFade: Vec2.optional(),
    })
    .optional(),
});

/** Serializable subset of CustomShaderOptions */
export const ShaderOptionsJsonSchema = z.object({
  useTriplanarMapping: z.union([z.boolean(), TriplanarMappingParamsJsonSchema]).optional(),
  /** Custom per-vertex attributes the shaders read, by name and GLSL type. Each is declared as an
   *  `attribute` in the vertex stage and forwarded to the fragment stage as `v_<name>`. Geoscript
   *  meshes rendered with the material must carry each one; they export without `render(attrs=)`. */
  vertexAttrs: z
    .record(
      z.string().refine(n => !THREE_BUILTIN_ATTRS.has(n), 'collides with a three.js attribute'),
      z.enum(['float', 'vec2', 'vec3', 'vec4'])
    )
    .optional(),
  /** Float per-vertex attribute used as the stack interpolation index (clamped to [0,1]) when
   *  the stack index source is `attr`; defaults to `stack_index`. Declared as a vertex attr
   *  automatically. */
  stackIndexAttr: z.string().optional(),
  /** Stack index source: the `props.stackIndex` uniform, the `stackIndexAttr` vertex attr, or
   *  `shaders.stackIndexShader`. Unset infers shader > attr > uniform from which are set. */
  stackIndexSource: z.enum(['uniform', 'attr', 'shader']).optional(),
  useGeneratedUVs: z.boolean().optional(),
  useWorldSpaceUVs: z.boolean().optional(),
  tileBreaking: z.object({ type: z.literal('neyret'), patchScale: z.number().optional() }).optional(),
  enableFog: z.boolean().optional(),
  antialiasColorShader: z.boolean().optional(),
  antialiasRoughnessShader: z.boolean().optional(),
  readRoughnessMapFromRChannel: z.boolean().optional(),
  disableToneMapping: z.boolean().optional(),
  randomizeUVOffset: z.boolean().optional(),
  useNoise2: z.boolean().optional(),
  useOrenNayarDiffuse: z.boolean().optional(),
  materialClass: z.enum(materialClassNameValues).optional(),
  /** Stochastic glints (`glint*` props); the variant follows graphics quality, compiled out at Low. */
  glints: z.boolean().optional(),
  pom: z
    .object({
      depth: z.number(),
      tier: z.enum(['field', 'projectedField', 'grid']).optional(),
      cellPitch: z.number().positive().optional(),
      cellType: z.string().optional(),
      hitType: z.string().optional(),
      intersect: z.enum(['march', 'safeStep', 'analytic']).optional(),
      minFeatureWidth: z.number().positive().optional(),
      lateralDist: z.boolean().optional(),
      steps: z.number().int().min(1).optional(),
      jitter: z.boolean().optional(),
      lodFadeStart: z.number().optional(),
      lodFadeRange: z.number().optional(),
      boundedSilhouette: z.boolean().optional(),
      applyReliefNormal: z.boolean().optional(),
      tangentSpace: z.boolean().optional(),
      selfShadow: z
        .object({
          lightDir: z.tuple([z.number(), z.number(), z.number()]),
          steps: z.number().int().min(1).optional(),
          strength: z.number().min(0).optional(),
          softness: z.number().positive().optional(),
        })
        .optional(),
      refinement: z.enum(['secant', 'binary']).optional(),
      refinementSteps: z.number().int().min(1).optional(),
      refineSkipThreshold: z.number().min(0).optional(),
      normalEps: z.number().positive().optional(),
      debug: z
        .enum(['heightmap', 'depth', 'normal', 'normalDelta', 'axis', 'hit', 'samples', 'evals', 'skip'])
        .optional(),
    })
    .optional(),
});

export const BoostSurfaceConfigSchema = z.object({
  /** Ground walk-speed override while the aux key is held and the player stands on this surface. */
  targetSpeed: z.number().nonnegative(),
  /** 0..1; fraction of live walk velocity locked into external vel on jump from this surface. */
  jumpRetention: z.number().min(0).max(1),
  /** Seconds to ramp from base walk speed up to `targetSpeed` after the aux key arms boost.
   *  Curve is a soft-knee smoothstep² (slow start, fast finish, soft top).  Default 0 = snap. */
  rampUpSeconds: z.number().nonnegative().optional(),
  /** If true (default), boost jump-retention launches along the floor's tangent plane (capped
   *  at ±45°) instead of purely horizontally — so a ramped strip launches you up the ramp. */
  followSurfaceSlope: z.boolean().optional(),
});
export type BoostSurfaceConfigDef = z.infer<typeof BoostSurfaceConfigSchema>;

/** Per-surface climbability / friction. Any omitted field falls back to the scene-level
 *  player config (`maxSlopeRadians` / `slopeSlide`). */
export const ClimbSurfaceConfigSchema = z
  .object({
    /** Max slope angle (radians) the player can stand on. Steeper surfaces never ground the
     *  player — they slide down under gravity — and jumps off them are denied. */
    maxClimbAngle: z
      .number()
      .min(0)
      .lt(Math.PI / 2)
      .optional(),
    /** Surface angle (radians) at which downhill sliding begins while still grounded. Can
     *  enable sliding on this surface even when the scene has no global `slopeSlide`. */
    slideMinAngle: z
      .number()
      .min(0)
      .lt(Math.PI / 2)
      .optional(),
    /** Peak downhill slide speed (units/sec), reached at `maxClimbAngle`. */
    slideMaxSpeed: z.number().nonnegative().optional(),
  })
  .refine(
    config =>
      config.maxClimbAngle === undefined ||
      config.slideMinAngle === undefined ||
      config.slideMinAngle < config.maxClimbAngle,
    {
      message: 'slideMinAngle must be less than maxClimbAngle',
      path: ['slideMinAngle'],
    }
  );
export type ClimbSurfaceConfigDef = z.infer<typeof ClimbSurfaceConfigSchema>;

export const ParkourMaterialMetaSchema = z.object({
  /** Default boost-surface config for objects using this material; an object's own
   *  `parkour.boostSurface` overrides this if set. */
  boostSurface: BoostSurfaceConfigSchema.optional(),
  /** Default climbability config for objects using this material; an object's own
   *  `parkour.climb` overrides this if set. */
  climb: ClimbSurfaceConfigSchema.optional(),
});
export type ParkourMaterialMeta = z.infer<typeof ParkourMaterialMetaSchema>;

/** Per-axis (0..1) on-ground external-velocity damping override while the player stands on a
 *  surface using this material/object.  Higher = velocity bleeds off faster.  Omitted = the
 *  scene-level default. */
export const ExternalVelocityDampingOverrideFields = {
  externalVelocityGroundDampingFactor: z
    .tuple([z.number().min(0).max(1), z.number().min(0).max(1), z.number().min(0).max(1)])
    .optional(),
} as const;

// UV generation lives in geoscript (`compute_uvs`); these align types are shared with its
// BFF wasm-bridge glue.
export const UvAlignAxisSchema = z.enum(['+x', '-x', '+y', '-y', '+z', '-z']);
export type UvAlignAxis = z.infer<typeof UvAlignAxisSchema>;

/**
 * Pins each UV island's rotation so texture axis `axis` follows local-space direction `up` on every
 * face (faces whose normal is within ~15° of `up` use `fallback`), instead of rotating islands freely
 * for tighter packing.  For anisotropic textures (planks, slats, stripes).
 */
export const MeshUvAlignSchema = z.object({
  up: UvAlignAxisSchema,
  fallback: UvAlignAxisSchema,
  axis: z.enum(['+v', '+u', '-v', '-u']),
});
export type MeshUvAlign = z.infer<typeof MeshUvAlignSchema>;

export const CustomShaderMatDefSchema = z.object({
  type: z.literal('customShader'),
  /** Geotoy display + geoscript-reference name; level-def keys materials by record name and ignores this. */
  name: z.string().optional(),
  props: ShaderPropsJsonSchema.optional(),
  options: ShaderOptionsJsonSchema.optional(),
  shaders: ShaderShadersJsonSchema.optional(),
  emissiveBypass: z.boolean().optional(),
  /** Two-output material: lit/tone-mapped base + all emissive (uniform/map/`emissiveShader`)
   *  routed to the bypass buffer. Requires a pipeline with `emissiveBypass: true`.
   *  See `CustomShaderOptions.inlineEmissiveBypass`. */
  inlineEmissiveBypass: z.boolean().optional(),
  /** If true, the camera will hard-snap rather than dither through this material, and the
   *  soft-occlusion shader effect is disabled for it. */
  nonPermeable: z.boolean().optional(),
  parkour: ParkourMaterialMetaSchema.optional(),
  ...ExternalVelocityDampingOverrideFields,
});

export const CustomBasicShaderMatDefSchema = z.object({
  type: z.literal('customBasicShader'),
  name: z.string().optional(),
  props: z
    .object({
      color: z.number().optional(),
      transparent: z.boolean().optional(),
      vertexColors: z.boolean().optional(),
      alphaTest: z.number().optional(),
      fogMultiplier: z.number().optional(),
    })
    .optional(),
  options: z
    .object({
      enableFog: z.boolean().optional(),
    })
    .optional(),
  emissiveBypass: z.boolean().optional(),
  /** If true, the camera will hard-snap rather than dither through this material. */
  nonPermeable: z.boolean().optional(),
  parkour: ParkourMaterialMetaSchema.optional(),
  ...ExternalVelocityDampingOverrideFields,
});

/**
 * A material whose `THREE.Material` instance is provided at runtime via `LevelLoadHandle.setMaterialFactories`.
 * Used for fully custom materials that can't be described in data (e.g. animated or shader-heavy materials).
 */
export const GeneratedMatDefSchema = z.object({
  type: z.literal('generated'),
  emissiveBypass: z.boolean().optional(),
  /** If true, the camera will hard-snap rather than dither through this material.
   *  The runtime-provided material must have `userData.nonPermeable = true` set manually. */
  nonPermeable: z.boolean().optional(),
  parkour: ParkourMaterialMetaSchema.optional(),
  ...ExternalVelocityDampingOverrideFields,
});

export const MaterialDefSchema = z.discriminatedUnion('type', [
  CustomShaderMatDefSchema,
  CustomBasicShaderMatDefSchema,
  GeneratedMatDefSchema,
]);

// A table entry without its matching schema field must fail to compile with the offending
// name — silent drift is how `lightMap` went dead and `stackIndexShader` lost file refs.
type TexSlotMissingFromProps = Exclude<TextureSlot, keyof ShaderPropsJson>;
type ShaderSlotMissingFromSchema = Exclude<ShaderSlotKey, keyof ShaderShadersJson>;
type ColorPropMissingFromProps = Exclude<(typeof COLOR_PROPS)[number], keyof ShaderPropsJson>;
const _schemaCoversTables: [
  TexSlotMissingFromProps extends never ? true : TexSlotMissingFromProps,
  ShaderSlotMissingFromSchema extends never ? true : ShaderSlotMissingFromSchema,
  ColorPropMissingFromProps extends never ? true : ColorPropMissingFromProps,
] = [true, true, true];
void _schemaCoversTables;

export type AmbientDistanceAmpParams = z.infer<typeof AmbientDistanceAmpParamsSchema>;
export type TriplanarMappingParamsJson = z.infer<typeof TriplanarMappingParamsJsonSchema>;
export type ReverseColorRampParamsJson = z.infer<typeof ReverseColorRampParamsSchema>;
export type ShaderShadersJson = z.infer<typeof ShaderShadersJsonSchema>;
export type ShaderPropsJson = z.infer<typeof ShaderPropsJsonSchema>;
export type ShaderOptionsJson = z.infer<typeof ShaderOptionsJsonSchema>;
export type CustomShaderMatDef = z.infer<typeof CustomShaderMatDefSchema>;
export type CustomBasicShaderMatDef = z.infer<typeof CustomBasicShaderMatDefSchema>;

export const ATTR_TYPES: readonly VertexAttrType[] = ['float', 'vec2', 'vec3', 'vec4'];
export const isValidAttrName = (name: string) =>
  /^[A-Za-z_]\w*$/.test(name) && !THREE_BUILTIN_ATTRS.has(name);

/** Resolved stack index source; undefined when no slot holds a (procedural) stack. */
export const stackIndexSourceFor = (def: CustomShaderMatDef): StackIndexSource | undefined =>
  STACK_CAPABLE_SLOTS.some(slot => {
    const h = def.props?.[slot] ?? '';
    return isStackHandle(h) || isLevelStackTextureKey(h);
  })
    ? (def.options?.stackIndexSource ??
      (def.shaders?.stackIndexShader ? 'shader' : def.options?.stackIndexAttr ? 'attr' : 'uniform'))
    : undefined;

/** Every per-vertex attribute the material reads: meshes rendered with it must carry these. */
export const materialAttrInputs = (def: { type: string }): Record<string, VertexAttrType> => {
  if (def.type !== 'customShader') {
    return {};
  }
  const cs = def as CustomShaderMatDef;
  return {
    ...cs.options?.vertexAttrs,
    ...(stackIndexSourceFor(cs) === 'attr' ? { [cs.options?.stackIndexAttr ?? 'stack_index']: 'float' } : {}),
  };
};
export type GeneratedMatDef = z.infer<typeof GeneratedMatDefSchema>;
export type MaterialDef = z.infer<typeof MaterialDefSchema>;
