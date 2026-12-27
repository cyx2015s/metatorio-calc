import test from 'node:test';
import assert from 'node:assert/strict';
import { solveVersions } from '../src/lib/runtime/solve-versions.ts';
import { factoryImplicitSignature } from '../src/lib/mechanics/factory-signature.ts';

const fixture = () => ({projects:[{id:1,context_id:'test',settings:{time_scale:'seconds',reactor_neighbours:{}},factories:[{
  id:2,name:'factory',settings:{planet:'nauvis'},strict_source:true,strict_sink:false,
  mechanics:[{id:3,enabled:true,mechanic:{type:'recipe',recipe:{id:'iron',quality:'normal'}}},{id:4,enabled:true,mechanic:{type:'solar'}}],
  targets:[{id:5,flow:'Electricity',amount:1}],external_inputs:[],target_expressions:[],
}]}]});
function read(document, stamp = 0, old = new Map()) {
  const reply = { session: 'editor', revision: 10, solve_generations: { factories: [[1, 2, stamp]], universes: [] } };
  return solveVersions(document, reply, old, new Map()).factories;
}

test('only the published generation decides whether a solve stays current', () => {
  const doc = fixture(), before = read(doc);
  doc.projects[0].factories[0].name = 'renamed';
  doc.projects[0].settings.time_scale = 'minutes';
  doc.projects[0].factories[0].mechanics.reverse();
  assert.equal(read(doc, 0, before), before);
  // Even a byte-identical undo or a hidden inherited change invalidates it.
  const updated = read(doc, 8, before);
  assert.notEqual(updated.get('1:2'), before.get('1:2'));
  assert.equal(updated.get('1:2').since, 8);
});

test('building stamps never serializes mechanisms, flows or solver inputs', () => {
  const doc = fixture();
  const factory = doc.projects[0].factories[0];
  for (const field of ['targets', 'settings', 'mechanics', 'budgets', 'external_inputs', 'target_expressions']) {
    Object.defineProperty(factory, field, {get() { throw Error(field + ' should not be read'); }});
  }
  assert.equal(read(doc, 4).get('1:2').since, 4);
});

test('implicit sources do not reload for target, mechanic or penalty-only edits', () => {
  const doc=fixture(), before=factoryImplicitSignature(doc,1,2),factory=doc.projects[0].factories[0];
  factory.targets[0].amount++;
  factory.mechanics[0].enabled=false;
  assert.equal(factoryImplicitSignature(doc,1,2),before);
  factory.external_inputs.push({id:6,flow:'Electricity',penalty:0});
  const withInput=factoryImplicitSignature(doc,1,2);
  assert.notEqual(withInput,before);
  factory.external_inputs[0].penalty=100;
  assert.equal(factoryImplicitSignature(doc,1,2),withInput);
});
