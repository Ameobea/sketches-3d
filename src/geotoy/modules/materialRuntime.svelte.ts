import type * as THREE from 'three';

import { buildMaterial, FallbackMat, HiddenMat, type MaterialDef } from 'src/geoscript/materials';
import { CustomShaderMaterial } from 'src/viz/shaders/customShader';
import { Textures } from 'src/geotoy/panels/materialEditor/state.svelte';
import { referencedTextureIDsForDef } from 'src/geotoy/modules/materialLoading.svelte';
import type { Viz } from 'src/viz';
import { composeMaterialDef } from 'src/viz/materials/flatSchema';
import type { RunMaterial } from 'src/geoscript/runner/types';
import { materialIsAnimated } from 'src/geotoy/modules/shaderTimeUse';
import { ATTR_TYPES, SHADER_SLOTS, isValidAttrName } from 'src/viz/materials/schema';
import type { VertexAttrType } from 'src/viz/shaders/customShader.types';

export interface MaterialRuntimeEntry {
  name: string;
  /** Latest landed build; null while the first build is in flight (render as `HiddenMat`). */
  material: THREE.Material | null;
  loading: boolean;
}

const isSharedMat = (m: THREE.Material) => m === FallbackMat || m === HiddenMat;

/**
 * Owns def → `THREE.Material` builds and their lifetime: per-id content hashing (incl.
 * referenced-texture metadata availability — a build that ran before metadata arrived
 * resolved its maps to nothing and must re-run once it lands), generation guards on
 * async landings, disposal of replaced builds, and per-material animation callbacks.
 */
export class MaterialRuntime {
  /** By def id. Reassigned wholesale so consumers can depend on it cheaply. */
  entries: Record<string, MaterialRuntimeEntry> = $state.raw({});
  err: string | null = $state(null);
  readonly allLoaded = $derived(Object.values(this.entries).every(e => !e.loading));
  /** Geoscript-visible material name → entry. */
  readonly byName = $derived(Object.fromEntries(Object.values(this.entries).map(e => [e.name, e])));

  private builds = new Map<string, { hash: string; gen: number; cb?: (t: number) => void }>();
  private errors: Record<string, string> = {};
  private shaderErrors: Record<string, string> = {};
  /** Custom attrs carried by the meshes last rendered with each material, by material name:
   *  what the material could declare as vertex attrs. */
  meshAttrs: Record<string, Record<string, VertexAttrType>> = $state.raw({});
  /** Composed defs of the last run's derived / code-defined materials, by entry id. */
  runDefs: Record<string, MaterialDef> = $state.raw({});
  private paletteDefs: Record<string, MaterialDef> = {};
  private defs: Record<string, MaterialDef> = {};
  private runMaterials: RunMaterial[] = [];
  private loadWaiters: (() => void)[] = [];

  constructor(
    private readonly viz: Viz,
    private readonly loader: THREE.ImageBitmapLoader
  ) {
    viz.renderer.debug.onShaderError = (gl, program, vs, fs) => this.onShaderError(gl, program, vs, fs);
  }

  /** GLSL failures surface asynchronously at a program's first use rather than from the
   *  build; three stamps the material name (our def id) into the source as `SHADER_NAME`. */
  private onShaderError(gl: WebGLRenderingContext, program: WebGLProgram, vs: WebGLShader, fs: WebGLShader) {
    const failed = [vs, fs].find(sh => !gl.getShaderParameter(sh, gl.COMPILE_STATUS));
    const src = gl.getShaderSource(failed ?? fs) ?? '';
    const log = (failed ? gl.getShaderInfoLog(failed) : gl.getProgramInfoLog(program)) ?? '';
    const id = src.match(/#define SHADER_NAME (.*)/)?.[1] ?? '';
    const def = this.defs[id];
    const slots = SHADER_SLOTS.flatMap(({ key, editor }) => {
      const code = ((def as { shaders?: Record<string, unknown> } | undefined)?.shaders ?? {})[key];
      const ix = typeof code === 'string' && code ? src.indexOf(code) : -1;
      if (ix < 0) {
        return [];
      }
      const start = src.slice(0, ix).split('\n').length;
      return [{ name: editor ?? key, start, end: start + (code as string).split('\n').length }];
    });
    const srcLines = src.split('\n');
    const msgs = [...log.matchAll(/ERROR: \d+:(\d+): (.*)/g)].slice(0, 6).map(([, lineStr, msg]) => {
      const line = Number(lineStr);
      const slot = slots.find(sl => line >= sl.start && line < sl.end);
      const where = slot ? `${slot.name} shader, line ${line - slot.start + 1}` : `generated line ${line}`;
      return `${where}: ${msg}\n    ${(srcLines[line - 1] ?? '').trim()}`;
    });
    const report = `GLSL ${failed === vs ? 'vertex' : 'fragment'} shader error\n${msgs.join('\n') || log}`;
    // The headless render harness fails renders on console errors carrying this prefix.
    console.error(`THREE.WebGLProgram: Shader Error (material "${def?.name ?? id}")\n${report}`);
    if (def) {
      this.shaderErrors[id] = `Material "${def.name}": ${report}`;
      this.reportErrors();
    }
  }

  /** Materials the last consumed run derived or defined in code. They're composed against the
   *  current palette on every sync, so palette edits reach them without a rerun. */
  setRunMaterials(
    runMaterials: RunMaterial[],
    meshes: { materialName: string; availableAttrs: Record<string, number> }[]
  ) {
    this.runMaterials = runMaterials;
    const fresh: typeof this.meshAttrs = {};
    for (const { materialName, availableAttrs } of meshes) {
      fresh[materialName] ??= {};
      for (const [name, itemSize] of Object.entries(availableAttrs)) {
        if (isValidAttrName(name)) {
          fresh[materialName][name] = ATTR_TYPES[itemSize - 1];
        }
      }
    }
    this.meshAttrs = { ...this.meshAttrs, ...fresh };
    this.sync(this.paletteDefs);
  }

  /** Rebuilds changed/new defs, removes deleted ones. Unchanged defs (by hash) are no-ops. */
  sync(paletteDefs: Record<string, MaterialDef>) {
    this.paletteDefs = paletteDefs;
    const runDefs: Record<string, MaterialDef> = {};
    const paletteByName = new Map(Object.values(paletteDefs).map(d => [d.name, d]));
    for (const { id, base, overrides } of this.runMaterials) {
      const baseDef = base === undefined ? undefined : paletteByName.get(base);
      // A base deleted since the run leaves its meshes on FallbackMat until the next run.
      if (base !== undefined && !baseDef) continue;
      runDefs[`run:${id}`] = { ...composeMaterialDef(baseDef, overrides), name: id };
    }
    this.runDefs = runDefs;
    const defs = { ...paletteDefs, ...runDefs };
    this.defs = defs;
    for (const [id, def] of Object.entries(defs)) {
      const texKey = referencedTextureIDsForDef(def)
        .map(tid => Textures.textures[tid]?.url ?? '')
        .join('|');
      const hash = `${JSON.stringify(def)}|${texKey}`;
      const prev = this.builds.get(id);
      if (prev?.hash === hash) continue;

      const gen = (prev?.gen ?? 0) + 1;
      if (prev?.cb) this.viz.unregisterBeforeRenderCb(prev.cb);
      this.builds.set(id, { hash, gen });
      delete this.errors[id];

      let result: THREE.Material | Promise<THREE.Material>;
      try {
        result = buildMaterial(this.loader, def, id);
      } catch (e) {
        this.recordError(id, def, e);
        result = FallbackMat;
      }

      if (result instanceof Promise) {
        // Keep showing the previous build (if any) until the new one lands.
        this.setEntry(id, { name: def.name, material: this.entries[id]?.material ?? null, loading: true });
        result
          .catch(e => {
            if (this.builds.get(id)?.gen === gen) this.recordError(id, def, e);
            return FallbackMat as THREE.Material;
          })
          .then(mat => this.land(id, def, gen, mat));
      } else {
        this.land(id, def, gen, result);
      }
    }

    for (const id of Object.keys(this.entries)) {
      if (id in defs) continue;
      const build = this.builds.get(id);
      if (build?.cb) this.viz.unregisterBeforeRenderCb(build.cb);
      this.builds.delete(id);
      delete this.errors[id];
      delete this.shaderErrors[id];
      const mat = this.entries[id].material;
      if (mat && !isSharedMat(mat)) queueMicrotask(() => mat.dispose());
      const next = { ...this.entries };
      delete next[id];
      this.entries = next;
    }
    this.reportErrors();
    this.flushLoadWaiters();
  }

  /** Resolves once no build is in flight. Waiters are resolved at build-landing points
   *  rather than reactively, so callers outside the effect graph (render harness) can await. */
  untilAllLoaded(): Promise<void> {
    if (this.allLoaded) {
      return Promise.resolve();
    }
    return new Promise(r => this.loadWaiters.push(r));
  }

  private flushLoadWaiters() {
    if (this.loadWaiters.length === 0 || !this.allLoaded) {
      return;
    }
    const waiters = this.loadWaiters;
    this.loadWaiters = [];
    for (const w of waiters) w();
  }

  private land(id: string, def: MaterialDef, gen: number, mat: THREE.Material) {
    const build = this.builds.get(id);
    if (build?.gen !== gen) {
      // Superseded (or removed) while in flight: this build never gets used.
      if (!isSharedMat(mat)) mat.dispose();
      return;
    }
    if (mat instanceof CustomShaderMaterial && materialIsAnimated(def)) {
      build.cb = curTimeSeconds => mat.setCurTimeSeconds(curTimeSeconds);
      this.viz.registerBeforeRenderCb(build.cb);
    }
    const prevMat = this.entries[id]?.material;
    delete this.shaderErrors[id];
    this.setEntry(id, { name: def.name, material: mat, loading: false });
    if (prevMat && prevMat !== mat && !isSharedMat(prevMat)) {
      // Deferred so the mesh-assignment effect flushes the swap first.
      queueMicrotask(() => prevMat.dispose());
    }
    this.reportErrors();
    this.flushLoadWaiters();
  }

  private setEntry(id: string, entry: MaterialRuntimeEntry) {
    this.entries = { ...this.entries, [id]: entry };
  }

  private recordError(id: string, def: MaterialDef, e: unknown) {
    this.errors[id] = `Material "${def.name ?? 'material'}": ${e instanceof Error ? e.message : String(e)}`;
  }

  private reportErrors() {
    const msgs = [...Object.values(this.errors), ...Object.values(this.shaderErrors)];
    this.err = msgs.length ? msgs.join('\n\n') : null;
  }
}
