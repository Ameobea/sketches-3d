import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { TreeDef } from 'src/geoscript/geotoyAPIClient';
import type { MaterialDef } from 'src/geoscript/materials';
import { planMaterialImport, snapshotMaterialTabs, type MaterialTabSnapshot } from './materialBundle';

const tree = (source: string): TreeDef =>
  ({
    version: 1,
    rootId: 'r',
    globalsSource: '',
    nodes: { r: { id: 'r', name: '_root', source, children: [] } },
  }) as any;
const tab = (id: string, kind: 'mesh' | 'texture', source: string): MaterialTabSnapshot => ({
  id,
  kind,
  name: id,
  tree: tree(source),
  preludeEjected: false,
});
const def = (map: string): MaterialDef => ({
  type: 'customShader',
  name: 'm',
  props: { map, normalMap: '7' },
});

test('snapshot is the handle tabs plus their import closure; import remaps collisions and reuses identical tabs', () => {
  const tabs = [
    tab('main', 'mesh', 'box(1) | render'),
    tab('texture', 'texture', 'import { n } from "noise:_root"\nn | render_texture(name="rock")'),
    tab('noise', 'texture', 'export n = texture(4, 4, |p| 0)'),
    tab('unrelated', 'texture', 'texture(4, 4, |p| 1) | render_texture'),
  ];
  const snapshot = snapshotMaterialTabs(def('procedural:texture:rock'), tabs);
  assert.deepEqual(
    snapshot.map(t => t.id),
    ['texture', 'noise']
  );
  assert.deepEqual(snapshotMaterialTabs(def('12'), tabs), []);

  // Destination already has different tabs under both ids.
  const dest = [tab('texture', 'texture', 'other'), tab('noise', 'texture', 'other')];
  const plan = planMaterialImport(def('procedural:texture:rock'), snapshot, dest);
  assert.deepEqual(
    plan.newTabs.map(t => t.id),
    ['texture_2', 'noise_2']
  );
  assert.equal((plan.def as any).props.map, 'procedural:texture_2:rock');
  assert.equal((plan.def as any).props.normalMap, '7');
  assert.match(plan.newTabs[0].tree.nodes.r.source, /from "noise_2:_root"/);

  // No collision: ids and sources are kept, and a second import adds nothing.
  const clean = planMaterialImport(def('procedural-stack:texture:rock'), snapshot, [tabs[0]]);
  assert.deepEqual(clean.newTabs, snapshot);
  const again = planMaterialImport(def('procedural-stack:texture:rock'), snapshot, [
    tabs[0],
    ...clean.newTabs,
  ]);
  assert.deepEqual(again.newTabs, []);
  assert.equal((again.def as any).props.map, 'procedural-stack:texture:rock');
});
