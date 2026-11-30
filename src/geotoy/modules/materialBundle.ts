import type {
  TabMetadata,
  TextureOutputGpuParams,
  TextureOutputMeta,
  TreeDef,
  TreeEntry,
} from 'src/geoscript/geotoyAPIClient';
import type { MaterialDef } from 'src/geoscript/materials';
import { referencedTabIds } from 'src/geoscript/treeCodegen';
import { TEXTURE_SLOTS } from 'src/viz/materials/schema';
import { buildProceduralHandle, parseProceduralHandle } from './proceduralHandleFormat';

/** A composition tab as carried by a library material: everything needed to recreate it. */
export interface MaterialTabSnapshot extends TreeEntry {
  preludeEjected: boolean;
  textureOutputs?: TextureOutputMeta[];
  textureParams?: Record<string, TextureOutputGpuParams>;
}

const handleTabIds = (def: MaterialDef): string[] =>
  def.type !== 'customShader'
    ? []
    : TEXTURE_SLOTS.flatMap(slot => {
        const parsed = parseProceduralHandle(def.props?.[slot] ?? '');
        return parsed ? [parsed.tabId] : [];
      });

/** The tabs `def`'s procedural texture handles depend on, plus everything those import. */
export const snapshotMaterialTabs = (
  def: MaterialDef,
  tabs: MaterialTabSnapshot[]
): MaterialTabSnapshot[] => {
  const byId = new Map(tabs.map(t => [t.id, t]));
  const seen = new Set<string>();
  const queue = handleTabIds(def);
  for (let id = queue.pop(); id !== undefined; id = queue.pop()) {
    const tab = byId.get(id);
    if (!tab || seen.has(id)) continue;
    seen.add(id);
    queue.push(...referencedTabIds(tab.tree));
  }
  return tabs.filter(t => seen.has(t.id));
};

const mapSources = (tree: TreeDef, f: (src: string) => string): TreeDef => ({
  ...tree,
  globalsSource: f(tree.globalsSource),
  nodes: Object.fromEntries(Object.entries(tree.nodes).map(([id, n]) => [id, { ...n, source: f(n.source) }])),
});

/**
 * Fits a library material's tab snapshot into a composition: a snapshot tab identical to an
 * existing one reuses it, the rest become new tabs under ids that don't collide.  Returns the
 * material with its handles pointed at the final ids, and the tabs to add.
 */
export const planMaterialImport = (
  def: MaterialDef,
  snapshot: MaterialTabSnapshot[],
  existing: readonly TreeEntry[]
): { def: MaterialDef; newTabs: MaterialTabSnapshot[] } => {
  const taken = new Set(existing.map(t => t.id));
  const idMap = new Map<string, string>();
  const fresh: MaterialTabSnapshot[] = [];
  for (const tab of snapshot) {
    const tree = JSON.stringify(tab.tree);
    const match = existing.find(t => t.kind === tab.kind && JSON.stringify(t.tree) === tree);
    if (match) {
      idMap.set(tab.id, match.id);
      continue;
    }
    let id = tab.id;
    for (let n = 2; taken.has(id); n += 1) id = `${tab.id}_${n}`;
    taken.add(id);
    idMap.set(tab.id, id);
    fresh.push(tab);
  }

  const remapImports = (src: string) =>
    src.replace(/(from\s+")([^":]+)(:)/g, (m, pre, tabId, post) =>
      idMap.has(tabId) ? `${pre}${idMap.get(tabId)}${post}` : m
    );
  const newTabs = fresh.map(tab => {
    const id = idMap.get(tab.id)!;
    return { ...tab, id, name: id === tab.id ? tab.name : id, tree: mapSources(tab.tree, remapImports) };
  });

  if (def.type !== 'customShader' || !def.props) return { def, newTabs };
  const props = { ...def.props };
  for (const slot of TEXTURE_SLOTS) {
    const parsed = parseProceduralHandle(props[slot] ?? '');
    const id = parsed && idMap.get(parsed.tabId);
    if (parsed && id) props[slot] = buildProceduralHandle(id, parsed.output, parsed.stack);
  }
  return { def: { ...def, props }, newTabs };
};

export const snapshotTabMeta = (tab: MaterialTabSnapshot): TabMetadata =>
  tab.kind === 'mesh'
    ? { kind: 'mesh', preludeEjected: tab.preludeEjected }
    : {
        kind: 'texture',
        preludeEjected: tab.preludeEjected,
        textureOutputs: tab.textureOutputs,
        textureParams: tab.textureParams,
      };
