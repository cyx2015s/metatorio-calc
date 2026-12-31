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
const fixedRows = new Set();
const lists = new Map();
const cargo = new Set();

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
    assert.ok(Number.isSafeInteger(scope));
    const [[name, rows]] = Object.entries(table);
    for (const row of rows) {
      for (const entry of name === 'target_expressions' ? row.terms : [row]) {
        assert.equal(Object.hasOwn(entry.flow, 'flow'), false);
        const fixed = entry.location != null;
        if (!lists.has(fixed)) lists.set(fixed,new Set());
        lists.get(fixed).add(name);
      }
    }
  }
  if (kind === 'row') {
    const { entry, index, project, scope } = sync.update;
    assert.ok(Number.isSafeInteger(scope));
    fixedRows.add(entry.location != null);
    assert.notEqual(entry.mechanic.type, 'local');
    if (entry.mechanic.peer) {
      assert.equal(entry.mechanic.type, 'process');
      cargo.add(JSON.stringify(entry.mechanic.process));
      assert.equal(entry.location.kind, 'planet');
      assert.equal(entry.mechanic.peer.kind, 'space');
      assert.ok(entry.mechanic.item);
    }
    const misdirect = patch => mergeDocument(previous, base, {
      ...sync, update: { ...sync.update, ...patch },
    });
    assert.equal(misdirect({ entry: { ...entry, id: entry.id + 1 } }), undefined);
    assert.equal(misdirect({scope:{factory:scope}}), undefined);
    assert.equal(misdirect({index:index + 1}), undefined);
    // A sibling may have the same row key at the same index. Its identity must survive.
    const tables = previous.projects.find(p => p.id === project).scopes;
    const current = actual.projects.find(p => p.id === project).scopes;
    for (const [i, table] of tables.entries()) {
      if (table.id !== scope) assert.equal(current[i], table);
    }
  }
  samples++;
}
assert.deepEqual(kinds, new Set([
  'full', 'current', 'revision-only', 'row', 'table', 'scalar',
]));
assert.deepEqual(fixedRows, new Set([false,true]));
for (const fixed of fixedRows) {
  assert.deepEqual(lists.get(fixed), new Set(['targets', 'external_inputs', 'target_expressions']));
}
assert.equal(cargo.size, 2, 'both installed route selections survive row updates');
assert.deepEqual(cells, new Set(['amount', 'constant', 'coefficient', 'penalty']));
console.log(samples, 'World publications match the full document');
