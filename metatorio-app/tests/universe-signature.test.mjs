import test from 'node:test';
import assert from 'node:assert/strict';
import { scopeKey, solveVersions } from '../src/lib/runtime/solve-versions.ts';

const home = 13, other = 7, factory = 3;
const doc = { projects: [{ id: 1, scopes: [factory, home, other].map(id => ({id})) }] };
const stamps = (a, b) => [[1, home, a], [1, other, b], [1, factory, b]];
function read(a, b, previous = new Map(), session = 'one') {
  return solveVersions(doc, {session, revision: 10, solve_generations: stamps(a, b)}, previous);
}

test('an unchanged sibling keeps its identity and lower revision bound', () => {
  const before = read(0, 2);
  assert.equal(read(0, 2, before), before);
  const local = read(6, 2, before);
  const changed = scopeKey(1, home);
  assert.notEqual(local.get(changed), before.get(changed));
  assert.equal(local.get(changed).since, 6);
  assert.equal(local.get(changed).owner,before.get(changed).owner);
  for (const scope of [other, factory]) {
    const key = scopeKey(1, scope);
    assert.equal(local.get(key), before.get(key));
    assert.equal(local.get(key).since, 2);
  }
  const shared = read(9, 9, local);
  for (const [key, value] of shared) assert.notEqual(value, local.get(key));
});

test('a different runtime cannot retain solutions at the same revision', () => {
  const before = read(5, 2);
  const after = read(5, 2, before, 'two');
  for (const [key, value] of after) assert.notEqual(value.owner, before.get(key).owner);
});

test('incomplete or malformed stamp tables cannot become a publication', () => {
  const valid = stamps(1, 2);
  for (const solve_generations of [undefined, null, [], valid.slice(1), [...valid, [2, 8, 2]],
    ...[[1, other, 2], [1, 9, 0], [1, factory, 1], [1, {factory:home}, 1], [1, -1, 1],
      [1, home, -1], [1, home, 4], [1, home, 0.5], [1, home], null]
      .map(first => [first, ...valid.slice(1)])]) {
    const reply = { session: 'one', revision: 3, solve_generations };
    assert.equal(solveVersions(doc, reply, new Map()), undefined);
  }
});
