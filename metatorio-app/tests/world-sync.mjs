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
  samples++;
}
assert.deepEqual(kinds, new Set([
  'full', 'current', 'revision-only', 'factory-row', 'universe-row',
  'factory-table', 'universe-table', 'scalar',
]));
assert.deepEqual(cells, new Set(['amount', 'constant', 'coefficient', 'penalty']));
console.log(samples, 'World publications match the full document');
