/**
 * Dumps every node source of every composition (latest version) as files, for tools that run
 * natively over the corpus (`cargo run -p geoscript_analysis --example census -- <dir>`).
 *
 *   bun scripts/geoscript-corpus-dump.ts --out <dir> [--db <path>]
 *
 * `<id>__<tree>__<node>.geo` holds a node's source; `<id>__<tree>.globals` its tree's
 * `_globals` source when there is one.
 */
import { Database } from 'bun:sqlite';
import { mkdirSync, rmSync, writeFileSync } from 'fs';
import { join } from 'path';

const optVal = (name: string) => {
  const ix = process.argv.indexOf(name);
  return ix === -1 ? undefined : process.argv[ix + 1];
};
const out = optVal('--out');
if (!out) {
  console.error('usage: bun scripts/geoscript-corpus-dump.ts --out <dir> [--db <path>]');
  process.exit(2);
}
const dbPath =
  optVal('--db') ?? join(import.meta.dir, '..', 'geoscript_backend', 'geoscript_backend.sqlite3');

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });

// not `readonly`: a WAL database with no `-shm` file beside it cannot be opened read-only
const rows = new Database(dbPath)
  .query(
    `SELECT c.id, v.tree FROM compositions c JOIN composition_versions v
       ON v.id = (SELECT MAX(id) FROM composition_versions WHERE composition_id = c.id)
     ORDER BY c.id`
  )
  .all() as { id: number; tree: string }[];

const slug = (s: string) => s.replace(/[^A-Za-z0-9_-]/g, '_');
let nodes = 0;
for (const { id, tree } of rows) {
  const parsed = JSON.parse(tree);
  const trees: { id: string; tree: any }[] = parsed.trees ?? [{ id: 'main', tree: parsed }];
  for (const { id: treeId, tree: t } of trees) {
    const prefix = `${String(id).padStart(3, '0')}__${slug(treeId)}`;
    if (t.globalsSource) {
      writeFileSync(join(out, `${prefix}.globals`), t.globalsSource);
    }
    for (const node of Object.values(t.nodes ?? {}) as { id: string; source?: string }[]) {
      if (node.source) {
        writeFileSync(join(out, `${prefix}__${slug(node.id)}.geo`), node.source);
        nodes += 1;
      }
    }
  }
}
console.log(`${rows.length} compositions, ${nodes} node sources → ${out}`);
