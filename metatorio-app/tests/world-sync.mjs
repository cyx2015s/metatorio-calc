// Feed the running client's merge function actual Rust publications, including
// requests against stale history. No interface mirror or checked-in fixture.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { mergeDocument } from '../src/lib/runtime/snapshot.ts';

const result = spawnSync('cargo', [
  'test', '--locked', '-p', 'metatorio-runtime', '--test', 'document_sync',
  '--no-default-features', '--features', 'highs', '--', '--show-output',
], {
  cwd: fileURLToPath(new URL('../../', import.meta.url)),
  env: { ...process.env, METATORIO_TRACE_SYNC: '1' },
  encoding: 'utf8',
  stdio: ['ignore', 'pipe', 'inherit'],
  maxBuffer: 64 * 1024 * 1024,
});
if (result.error) throw result.error;
if (result.status !== 0) {
  process.stderr.write(result.stdout.replace(/^METATORIO_SYNC .*$/gm, ''));
  process.exit(result.status ?? 1);
}

function freeze(value) {
  if (value && typeof value === 'object') {
    Object.freeze(value);
    for (const child of Object.values(value)) freeze(child);
  }
  return value;
}

const kinds = new Set();
const cells = new Set();
const owners = new Set();
const lists = {factory:new Set(), universe:new Set()};
const cargo = new Set();
const collisions = new Set();
const prefix = 'METATORIO_SYNC ';
let samples = 0;
for (const line of result.stdout.split(/\r?\n/)) {
  if (!line.startsWith(prefix)) continue;
  const { previous, base, sync, expected } = JSON.parse(line.slice(prefix.length));
  const { kind } = sync.update;
  const actual = mergeDocument(freeze(previous), base, sync);
  assert.deepEqual(actual, expected, `${kind} from ${base} to ${sync.revision}`);
  kinds.add(kind);
  if (kind === 'scalar') cells.add(sync.update.cell.kind);
  if (kind === 'table') {
    const {scope, table} = sync.update;
    assert.equal(Object.keys(scope).length, 1);
    const [owner] = Object.keys(scope);
    const [[name, rows]] = Object.entries(table);
    for (const row of rows) {
      for (const entry of name === 'target_expressions' ? row.terms : [row]) {
        assert.equal(Object.hasOwn(entry, 'location'), owner === 'universe');
        assert.equal(Object.hasOwn(entry.flow, 'flow'), false);
        lists[owner].add(name);
      }
    }
  }
  if (kind === 'row') {
    const { entry, index, project, scope } = sync.update;
    const keys = Object.keys(scope);
    assert.equal(keys.length, 1);
    const [owner] = keys;
    owners.add(owner);
    assert.equal(Object.hasOwn(entry, 'location'), owner === 'universe');
    assert.notEqual(entry.mechanic.type, 'local');
    if (['rocket-export', 'orbital-drop'].includes(entry.mechanic.type)) {
      cargo.add(entry.mechanic.type);
      assert.deepEqual(Object.keys(entry.mechanic).sort(), ['item', 'type']);
    }
    const misdirect = patch => mergeDocument(previous, base, {
      ...sync, update: { ...sync.update, ...patch },
    });
    assert.equal(misdirect({ entry: { ...entry, id: entry.id + 1 } }), undefined);
    // Change just the owner kind. The other table can have the very same
    // numeric address and row key, so checking only IDs cannot catch this.
    const other = owner === 'factory' ? 'universe' : 'factory';
    const tables = previous.projects.find(p => p.id === project)[other === 'factory' ? 'factories' : 'universes'];
    const opposite = tables?.find(table => table.id === scope[owner]);
    if (opposite?.mechanics[index]?.id === entry.id) {
      collisions.add(owner);
      assert.equal(misdirect({ scope: { [other]: scope[owner] } }), undefined);
      assert.equal(misdirect({ scope: { ...scope, [other]: scope[owner] } }), undefined);
    }
  }
  samples++;
}
assert.deepEqual(kinds, new Set([
  'full', 'current', 'revision-only', 'row', 'table', 'scalar',
]));
assert.deepEqual(owners, new Set(['factory', 'universe']));
for (const owner of owners) {
  assert.deepEqual(lists[owner], new Set(['targets', 'external_inputs', 'target_expressions']));
}
assert.deepEqual(collisions, owners);
assert.deepEqual(cargo, new Set(['rocket-export', 'orbital-drop']));
assert.deepEqual(cells, new Set(['amount', 'constant', 'coefficient', 'penalty']));
console.log(samples, 'World publications match the full document');
