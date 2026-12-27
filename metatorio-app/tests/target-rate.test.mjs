import test from 'node:test';
import assert from 'node:assert/strict';
import { parseTargetRate } from '../src/lib/target-rate.ts';

const rate = (text, energy = false) => parseTargetRate(text, 'minutes', energy);
test('nonzero targets cannot silently underflow at any scaling step', () => {
  for (const text of ['1e-400', '-2e-600', '1e-999 + 2', '5e-324/min', '5e-324/h',
    '1e-200 * 1e-200', '1e-200 / 1e200', '1e-320 p', '1/0', '0/0', '']) {
    assert.equal(rate(text), null, text);
  }
  for (const text of ['1e-320pW', '1e-400W']) assert.equal(rate(text, true), null, text);
});

test('explicit zero, exact cancellation and representable tiny rates stay valid', () => {
  for (const text of ['0e-400', '0/1e-50', '1 - 1', '1e-300 * 0']) assert.equal(rate(text), 0, text);
  assert.equal(rate('0e-400W', true), 0);
  assert.equal(rate('5e-324/s'), Number.MIN_VALUE);
  assert.equal(rate('1e-307/s'), 1e-307);
  assert.equal(rate('2 * (3 + 4) /s'), 14);
  assert.equal(rate('1.5k/min'), 25);
  assert.equal(rate('5MW', true), 5e6);
});
