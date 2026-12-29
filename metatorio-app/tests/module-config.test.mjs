import assert from 'node:assert/strict';
import test from 'node:test';
import { fillLastSlot, modulePage, pasteAdjustment } from '../src/lib/ui/module-config.ts';

const a = {id: 'speed-module', quality: 'normal'};
const b = {id: 'quality-module', quality: 'rare'};
const tower = {beacon: {id: 'beacon', quality: 'rare'}, modules: [[b, 3]], count: 2, share: 1.5};
const source = {modules: [a, b, b], beacons: [tower]};
const maxSlots = 2 * 65535;

test('offer only nonempty adjustments and keep the clipboard intact', () => {
  const original = structuredClone(source);
  assert.equal(pasteAdjustment(source, null, true), null);
  assert.equal(pasteAdjustment(source, 3, false), null);
  assert.equal(pasteAdjustment(source, 0, true), null);
  assert.equal(pasteAdjustment({modules: [], beacons: [tower]}, 99, true), null);
  assert.deepEqual(pasteAdjustment(source, 2, true), {
    config: {modules: [a, b], beacons: []}, discarded: 1, skipped: 1,
  });
  assert.deepEqual(pasteAdjustment(source, 0, false), {
    config: {modules: [], beacons: [tower]}, discarded: 3, skipped: 0,
  });
  assert.deepEqual(source, original);
});

test('fill sends one final index and preserves the last installed grade', () => {
  assert.equal(fillLastSlot([], 1), null);
  for (const slots of [null, 0, 1, 3]) assert.equal(fillLastSlot(source.modules, slots), null);
  assert.deepEqual(fillLastSlot(source.modules, maxSlots), {slot: maxSlots - 1, module: b});
});

test('slot pages cover every real index including offline overflow, with bounded controls', () => {
  for (const [installed, capacity] of [[0, null], [0, maxSlots], [maxSlots, null], [65, 1], [3, 5]]) {
    let next = 0;
    const {pages} = modulePage(installed, capacity, 1);
    for (let page = 1; page <= pages; page++) {
      const view = modulePage(installed, capacity, page);
      assert.ok(view.slots.length <= 8);
      for (const slot of view.slots) assert.equal(slot, next++);
    }
    assert.equal(next, Math.max(installed, capacity ?? 0));
    assert.equal(modulePage(installed, capacity, pages + 1).page, pages);
  }
});
