import test from 'node:test';
import assert from 'node:assert/strict';
import { solveVersions } from '../src/lib/runtime/solve-versions.ts';

const doc = { projects: [{ id: 1, factories: [], universes: [{ id: 3 }, { id: 7 }] }] };
function read(a, b, previous = new Map(), session = 'one') {
  return solveVersions(doc, {
    session, revision: 10, solve_generations: { factories: [], universes: [[1, 3, a], [1, 7, b]] },
  }, new Map(), previous).universes;
}

test('an unchanged sibling keeps its identity and lower revision bound', () => {
  const before = read(0, 2);
  assert.equal(read(0, 2, before), before);
  const local = read(6, 2, before);
  assert.notEqual(local.get('1:3'), before.get('1:3'));
  assert.equal(local.get('1:3').since, 6);
  assert.equal(local.get('1:7'), before.get('1:7'));
  assert.equal(local.get('1:7').since, 2);
  const shared = read(9, 9, local);
  for (const [key, value] of shared) assert.notEqual(value, local.get(key));
});

test('a different runtime cannot retain solutions at the same revision', () => {
  const before = read(5, 2);
  const after = read(5, 2, before, 'two');
  for (const [key, value] of after) assert.notEqual(value.key, before.get(key).key);
});

test('incomplete or malformed stamp tables cannot become a publication', () => {
  const valid = [[1, 3, 1], [1, 7, 2]];
  for (const universes of [undefined, null, [], valid.slice(1), [...valid, [2, 8, 2]],
    ...[[1, 7, 2], [1, 9, 0], [1, 3, -1], [1, 3, 4], [1, 3, 0.5], [1, 3], null]
      .map(first => [first, valid[1]])]) {
    const reply = { session: 'one', revision: 3, solve_generations: { factories: [], universes } };
    assert.equal(solveVersions(doc, reply, new Map(), new Map()), undefined);
  }
});
