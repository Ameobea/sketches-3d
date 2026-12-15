import * as THREE from 'three';

import { GraphicsQuality } from 'src/viz/conf';

/** Forces a variant regardless of graphics quality (demo / tests); materials use `true`. */
export type GlintVariant = 'cheap' | 'filtered';
export const GLINT_MODE_DEFINE: Record<GlintVariant | 'off', number> = { off: 0, cheap: 1, filtered: 2 };

export const glintMode = (glints: boolean | GlintVariant | undefined, quality: GraphicsQuality): number =>
  typeof glints === 'string'
    ? GLINT_MODE_DEFINE[glints]
    : !glints || quality === GraphicsQuality.Low
      ? 0
      : quality === GraphicsQuality.Medium
        ? 1
        : 2;

export const GLINT_DEFAULTS = {
  glintDensity: 4392,
  glintScale: 0.0055,
  glintIntensity: 0.7,
  glintRoughness: 0.077,
  glintSpread: 0.5,
  glintColor: 0xffffff,
  glintBloom: 0.59,
};

export interface GlintProps {
  /** Flecks per unit² (world units, or object units under object-space triplanar). Scaled per fragment by `glintMap`. */
  glintDensity?: number;
  /** Fleck edge length in the same units; the finest cell size. */
  glintScale?: number;
  /** Multiplier on the glint lobe; 1 = a microfacet lobe whose far-field average is `coverage × Beckmann(glintSpread)`. */
  glintIntensity?: number;
  /** Slope-space width of each fleck's reflection; smaller = tighter, brighter, rarer sparkles. */
  glintRoughness?: number;
  /** Beckmann α of the fleck orientation distribution around the shading normal. */
  glintSpread?: number;
  /** Fleck F0 (sRGB hex or linear `Color`). */
  glintColor?: number | THREE.Color;
  /** Glint radiance also written to the emissive-bypass (bloom) buffer, × this; needs `inlineEmissiveBypass`. */
  glintBloom?: number;
  /** `.r` ∈ [0,1] scales the fleck density, sampled with the material's UV scheme. */
  glintMap?: THREE.Texture;
}

export const buildGlintUniforms = (p: GlintProps) => ({
  glintDensity: { value: p.glintDensity ?? GLINT_DEFAULTS.glintDensity },
  glintScale: { value: p.glintScale ?? GLINT_DEFAULTS.glintScale },
  glintIntensity: { value: p.glintIntensity ?? GLINT_DEFAULTS.glintIntensity },
  glintRoughness: { value: p.glintRoughness ?? GLINT_DEFAULTS.glintRoughness },
  glintSpread: { value: p.glintSpread ?? GLINT_DEFAULTS.glintSpread },
  glintColor: {
    value:
      p.glintColor instanceof THREE.Color
        ? p.glintColor.clone()
        : new THREE.Color().setHex(p.glintColor ?? GLINT_DEFAULTS.glintColor, THREE.SRGBColorSpace),
  },
  glintBloom: { value: p.glintBloom ?? GLINT_DEFAULTS.glintBloom },
  ...(p.glintMap ? { glintMap: { value: p.glintMap } } : {}),
});

// An extra specular lobe per analytic light over cells in the planes of a triplanar projection, in slope space
// around the shading normal with Beckmann(glintSpread) fleck orientations P22; both modes' expectation is
// `coverage · mask · P22`. `cheap`: one cell at the power-of-2 footprint level, one sampled
// fleck normal, Gaussian spike. `filtered` (after Deliot & Belcour 2023, Zirr & Kaplanyan 2016): per-axis footprint
// LODs blended across the top quarter of each octave, box-filtered over the ≤2×2 cells the footprint touches, the
// slope plane gridded at the fleck lobe width and interpolated bilinearly; each (cell, slope cell) holds a fixed
// Poisson(ρL²·∫P22) count of reflecting flecks, so the result is temporally stable and its variance falls as 1/N.
export const GLINT_PARS_GLSL = (maskSampler: string | null) => /* glsl */ `
uniform float glintDensity, glintScale, glintIntensity, glintRoughness, glintSpread, glintBloom;
uniform vec3 glintColor;
${maskSampler ? 'uniform sampler2D glintMap;' : ''}
#if GLINT_MODE > 0

vec3 glW;
vec2 glQ[3], glF[3];
vec3 glT[3], glB[3];
float glMask, glA2, glR;

void glintSetup(vec3 p, vec3 n, mat3 toView, vec3 N, float aaKernel, float mask) {
  vec3 w = pow(abs(normalize(n)), vec3(4.));
  w /= dot(w, vec3(1.));
  w *= step(0.05, w);
  glW = w / dot(w, vec3(1.));
  vec3 dx = dFdx(p), dy = dFdy(p);
  for (int a = 0; a < 3; a++) {
    int iu = (a + 1) % 3, iv = (a + 2) % 3;
    glQ[a] = vec2(p[iu], p[iv]);
    glF[a] = abs(vec2(dx[iu], dx[iv])) + abs(vec2(dy[iu], dy[iv]));
    vec3 t = toView[iu] - N * dot(N, toView[iu]);
    glT[a] = t * inversesqrt(max(dot(t, t), 1e-12));
    glB[a] = cross(N, glT[a]);
  }
  glA2 = glintSpread * glintSpread + aaKernel;
  glR = sqrt(glintRoughness * glintRoughness + aaKernel);
  glMask = saturate(mask);
}

float glintCoverage() { return min(glintDensity * glintScale * glintScale, 1.); }

#if GLINT_MODE == 1
uvec4 glPcg(uvec4 v) {
  v = v * 1664525u + 1013904223u;
  v.x += v.y * v.w; v.y += v.z * v.x; v.z += v.x * v.y; v.w += v.y * v.z;
  v ^= v >> 16u;
  v.x += v.y * v.w; v.y += v.z * v.x; v.z += v.x * v.y; v.w += v.y * v.z;
  return v;
}

vec4 glRand(ivec2 c, ivec2 j, int salt) {
  uint s = uint(salt);
  return vec4(glPcg(uvec4(uvec2(c), uvec2(j) + uvec2(s * 0x9E3779B9u, s * 0x85EBCA6Bu)))) * (1. / 4294967296.);
}

float glintSlopeD(vec3 H, vec3 N) {
  float D = 0.;
  for (int a = 0; a < 3; a++) {
    if (glW[a] == 0.) continue;
    vec2 s = vec2(dot(H, glT[a]), dot(H, glB[a])) / dot(H, N);
    float lvl = max(ceil(log2(max(max(glF[a].x, glF[a].y), 1e-9) / glintScale)), 0.);
    float L = glintScale * exp2(lvl), n = glintDensity * L * L;
    vec4 r = glRand(ivec2(floor(glQ[a] / L)), ivec2(0), int(lvl) * 3 + a);
    float nm = n * glMask;
    if (r.w >= nm) continue;
    vec2 ds = s - sqrt(-glA2 * log(max(r.x, 1e-7))) * vec2(cos(6.2831853 * r.y), sin(6.2831853 * r.y));
    D += glW[a] * exp(-dot(ds, ds) / (glR * glR)) / (PI * glR * glR) * glMask / min(nm, 1.);
  }
  return D * glintCoverage();
}
#elif GLINT_MODE == 2
uint glMix(uint x) {
  x ^= x >> 16u; x *= 0x7feb352du; x ^= x >> 15u; x *= 0x846ca68bu;
  return x ^ (x >> 16u);
}

// Poisson(lam) by inversion of one uniform (p0 = e^-lam); past lam = 4 a rounded near-normal from a second one.
float glintCount(float lam, float p0, ivec2 c, ivec2 j, int salt) {
  uint h = glMix(uint(c.x) * 0x8da6b343u ^ uint(c.y) * 0xd8163841u ^ uint(j.x) * 0xcb1ab31fu ^ uint(j.y) * 0x165667b1u ^ uint(salt));
  float u = float(h) * (1. / 4294967296.);
  if (u <= p0) return 0.;
  if (lam > 4.) return max(0., floor(lam + sqrt(lam) * 2.4494897 * (u + float(glMix(h)) * (1. / 4294967296.) - 1.) + 0.5));
  float p = p0, cdf = p, k = 0.;
  for (int i = 0; i < 10; i++) {
    if (u <= cdf) break;
    k += 1.;
    p *= lam / k;
    cdf += p;
  }
  return k;
}

float glintSlopeD(vec3 H, vec3 N) {
  float D = 0., cut = 3. * sqrt(glA2) + 2. * glR;
  for (int a = 0; a < 3; a++) {
    if (glW[a] == 0.) continue;
    vec2 s = vec2(dot(H, glT[a]), dot(H, glB[a])) / dot(H, N);
    if (dot(s, s) > cut * cut) continue;
    vec2 g = s / glR - 0.5, j0 = floor(g), fw = g - j0;
    vec4 pj, wj = vec4((1. - fw.x) * (1. - fw.y), fw.x * (1. - fw.y), (1. - fw.x) * fw.y, fw.x * fw.y);
    for (int k = 0; k < 4; k++) {
      vec2 sc = (j0 + vec2(k & 1, k >> 1) + 0.5) * glR;
      pj[k] = exp(-dot(sc, sc) / glA2) / (PI * glA2) * glR * glR;
    }
    vec2 f = glF[a], lf = log2(max(f, 1e-9) / glintScale), l0 = max(floor(lf) + 1., 0.);
    vec2 t = mix(vec2(0.), clamp(fract(lf) * 4. - 3., 0., 1.), greaterThan(lf, vec2(-1.)));
    for (int li = 0; li < 4; li++) {
      vec2 sl = vec2(li & 1, li >> 1), wl2 = mix(1. - t, t, sl);
      float wl = wl2.x * wl2.y;
      if (wl <= 0.) continue;
      vec2 lvl = l0 + sl, L = glintScale * exp2(lvl), h = f / (2. * L);
      vec2 u = glQ[a] / L, c0 = floor(u - h), c1 = floor(u + h);
      vec2 w1 = vec2(c1.x > c0.x ? (u.x + h.x - c1.x) / (2. * h.x) : 0., c1.y > c0.y ? (u.y + h.y - c1.y) / (2. * h.y) : 0.);
      float n = glintDensity * L.x * L.y;
      vec4 lam = n * glMask * pj, p0 = exp(-lam);
      int salt = (int(lvl.x) * 64 + int(lvl.y)) * 3 + a;
      for (int ci = 0; ci < 4; ci++) {
        vec2 sel = vec2(ci & 1, ci >> 1);
        vec2 ws = mix(1. - w1, w1, sel);
        float wc = ws.x * ws.y;
        if (wc <= 0.) continue;
        ivec2 c = ivec2(mix(c0, c1, sel));
        float acc = 0.;
        for (int k = 0; k < 4; k++) {
          if (wj[k] > 0.) acc += wj[k] * glintCount(lam[k], p0[k], c, ivec2(j0) + ivec2(k & 1, k >> 1), salt);
        }
        D += glW[a] * wl * wc * acc / (n * glR * glR);
      }
    }
  }
  return D * glintCoverage();
}
#endif

void glintDirect(IncidentLight dl, vec3 N, vec3 V, inout vec3 acc) {
  float NL = dot(N, dl.direction);
  if (NL <= 0. || glMask <= 0.) return;
  vec3 H = normalize(dl.direction + V);
  float NH = dot(N, H);
  if (NH <= 0.) return;
  float D = glintSlopeD(H, N) / pow4(NH);
  if (D <= 0.) return;
  acc += dl.color * NL * D * V_GGX_SmithCorrelated(sqrt(glA2), NL, max(dot(N, V), 1e-4)) * F_Schlick(glintColor, 1., saturate(dot(V, H))) * glintIntensity;
}
#endif
`;
