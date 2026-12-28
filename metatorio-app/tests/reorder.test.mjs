import test from 'node:test';
import assert from 'node:assert/strict';
import {reorderIds} from '../src/lib/reorder.ts';

function fixture(ids) {
  let items = ids.map(id => ({id}));
  const moves = [];
  const orders = [];
  return {moves, orders, read: () => items, async replace(order) {
    orders.push(order);
    items = order.map(id => items.find(item => item.id === id));
  }, async move(id, position) {
    moves.push({id, position});
    const next = [...items];
    next.splice(Math.min(position, next.length - 1), 0, ...next.splice(next.findIndex(e => e.id === id), 1));
    items = next;
  }};
}
function* permutations(items) {
  if (!items.length) {yield []; return;}
  for (let i = 0; i < items.length; i++) {
    for (const tail of permutations(items.filter((_, index) => index !== i))) yield [items[i], ...tail];
  }
}

test('every permutation of six entries reaches the requested order without mutating it', async () => {
  for (const order of permutations([1, 2, 3, 4, 5, 6])) {
    const f = fixture([1, 2, 3, 4, 5, 6]);
    await reorderIds(Object.freeze(order), f.read, f.move, f.replace);
    assert.deepEqual(f.read().map(e => e.id), order);
    assert.equal(f.moves.length + f.orders.length, order.every((id, i) => id === i + 1) ? 0 : 1);
  }
});
test('single-item drag in either direction uses exactly one write, unchanged lists use none', async () => {
  for (const length of [0, 1, 2, 10, 100]) {
    const initial = Array.from({length}, (_, id) => id);
    const unchanged = fixture(initial);
    await reorderIds(initial, unchanged.read, unchanged.move);
    assert.equal(unchanged.moves.length, 0);
    for (let from = 0; from < length; from++) for (let to = 0; to < length; to++) {
      const order = [...initial];
      order.splice(to, 0, ...order.splice(from, 1));
      const f = fixture(initial);
      await reorderIds(order, f.read, f.move);
      assert.deepEqual(f.read().map(e => e.id), order);
      assert.equal(f.moves.length, from === to ? 0 : 1);
    }
  }
});
test('a stale whole order cannot partially apply or reread a changed request', async () => {
  const order = [4, 3, 2, 1], f = fixture([1, 2, 3, 4]);
  const pending = reorderIds(order, f.read, f.move, async ids => {
    await Promise.resolve();
    assert.deepEqual(ids, [4, 3, 2, 1]);
    if (ids.length !== f.read().length) throw Error('stale order');
    await f.replace(ids);
  });
  f.read().splice(1, 1);
  order.splice(0, order.length, 99);
  await assert.rejects(pending, /stale order/);
  assert.deepEqual(f.read().map(e => e.id), [1, 3, 4]);
  assert.deepEqual([f.orders, f.moves], [[], []]);
});
test('single-move-only callers never replay a multi-row reorder as several writes', async () => {
  for (const order of [[4, 3, 2, 1], [2, 1, 4, 3], [2, 1, 3], [2, 1, 3, 5]]) {
    const f = fixture([1, 2, 3, 4]);
    await assert.rejects(reorderIds(order, f.read, f.move), /重新拖动/);
    assert.deepEqual(f.moves, []);
  }
});
test('stale membership or duplicate siblings never reach either write path', async () => {
  for (const [current, requested] of [
    [[1, 2, 1, 3, 4], [1, 2, 3, 4, 1]],
    [[1, 2, 1, 3], [2, 1, 1, 3]],
    [[1, 2, 3], [1, 1, 3]],
    [[1, 2, 3], [3, 1, 4]],
    [[1, 2, 3], [3, 1]],
  ]) {
    const f = fixture(current);
    await assert.rejects(reorderIds(requested, f.read, f.move, f.replace), /重新拖动/);
    assert.deepEqual([f.moves, f.orders], [[], []]);
    assert.deepEqual(f.read().map(e => e.id), current);
  }
});
test('a rejected move or whole order is never retried', async () => {
  for (const order of [[3, 2, 1], [2, 3, 1]]) {
    const failure = new Error('rejected'); let writes = 0;
    const reject = async () => { writes++; throw failure; };
    await assert.rejects(reorderIds(order, fixture([1, 2, 3]).read, reject, reject), error => error === failure);
    assert.equal(writes, 1);
  }
});
