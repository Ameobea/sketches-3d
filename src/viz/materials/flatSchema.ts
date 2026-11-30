import { z } from 'zod';

import {
  COLOR_PROPS,
  CustomBasicShaderMatDefSchema,
  ShaderOptionsJsonSchema,
  ShaderPropsJsonSchema,
  ShaderShadersJsonSchema,
  TEXTURE_SLOTS,
} from './schema';

export type FlatSection = 'props' | 'options' | 'shaders' | 'top';
export type FlatKind = 'num' | 'bool' | 'str' | 'color' | 'vec2' | 'tex' | 'json' | { enum: string[] };
export interface FlatKey {
  section: FlatSection;
  kind: FlatKind;
  /** Also valid on `customBasicShader`. */
  basic: boolean;
}

/** Gameplay fields (`parkour`, `nonPermeable`, velocity damping) are deliberately absent:
 *  Geoscript materials inherit them from their base and can't set them. */
const TOP_LEVEL_KEYS = ['emissiveBypass', 'inlineEmissiveBypass'] as const;

const kindOf = (name: string, js: any): FlatKind => {
  if ((COLOR_PROPS as readonly string[]).includes(name)) return 'color';
  if ((TEXTURE_SLOTS as readonly string[]).includes(name)) return 'tex';
  const consts = js.anyOf?.map((v: any) => v.const);
  if (consts?.every((c: unknown) => typeof c === 'string')) return { enum: consts };
  if (js.enum) return { enum: js.enum };
  const type = Array.isArray(js.type) ? js.type.filter((t: string) => t !== 'null') : [js.type];
  if (type.length !== 1) return 'json';
  switch (type[0]) {
    case 'number':
      return 'num';
    case 'boolean':
      return 'bool';
    case 'string':
      return 'str';
    case 'array':
      return js.prefixItems?.length === 2 && js.prefixItems.every((i: any) => i.type === 'number')
        ? 'vec2'
        : 'json';
    default:
      return 'json';
  }
};

const build = (): Record<string, FlatKey> => {
  const basicShape = CustomBasicShaderMatDefSchema.shape;
  const basicKeys = new Set([
    ...Object.keys(basicShape.props.unwrap().shape),
    ...Object.keys(basicShape.options.unwrap().shape),
    'emissiveBypass',
  ]);
  const out: Record<string, FlatKey> = {};
  const add = (name: string, section: FlatSection, kind: FlatKind) => {
    if (out[name]) throw new Error(`flat material key collision: ${name}`);
    out[name] = { section, kind, basic: basicKeys.has(name) };
  };
  const sections = {
    props: ShaderPropsJsonSchema,
    options: ShaderOptionsJsonSchema,
    shaders: ShaderShadersJsonSchema,
  };
  for (const [section, schema] of Object.entries(sections)) {
    const props = (z.toJSONSchema(schema) as any).properties;
    for (const [name, js] of Object.entries(props)) add(name, section as FlatSection, kindOf(name, js));
  }
  for (const name of TOP_LEVEL_KEYS) add(name, 'top', 'bool');
  return out;
};

/** Flat Geoscript-facing material key namespace, derived from the zod schemas. The Rust-side
 *  validation table (`geoscript/src/material_schema.rs`) is generated from this. */
export const FLAT_MATERIAL_KEYS = build();

/** Applies flat-key overrides (as emitted by a Geoscript run) onto a copy of `base`, or onto
 *  an empty def when the material is base-less. */
export const composeMaterialDef = <D extends { type: string }>(
  base: D | undefined,
  overrides: Record<string, unknown>
): D => {
  const def: any = base ? structuredClone(base) : {};
  for (const [key, val] of Object.entries(overrides)) {
    const section = key === 'type' ? 'top' : FLAT_MATERIAL_KEYS[key].section;
    if (section === 'top') def[key] = val;
    else (def[section] ??= {})[key] = val;
  }
  return def;
};
