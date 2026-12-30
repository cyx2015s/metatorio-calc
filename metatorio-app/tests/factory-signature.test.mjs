import test from 'node:test';
import assert from 'node:assert/strict';
import { scopeKey, solveVersions } from '../src/lib/runtime/solve-versions.ts';
import { inventoryKey, unpricedSources } from '../src/lib/mechanics/sources.ts';

const site = project => inventoryKey(project, {factory:2}, 'original');

const fixture = () => ({projects:[{id:1,context_id:'test',settings:{time_scale:'seconds',reactor_neighbours:{}},factories:[{
  id:2,name:'factory',settings:{planet:'nauvis',surface:null},strict_source:true,strict_sink:false,
  mechanics:[{id:3,enabled:true,mechanic:{type:'recipe',recipe:{id:'iron',quality:'normal'}}},{id:4,enabled:true,mechanic:{type:'solar'}}],
  targets:[{id:5,flow:'Electricity',amount:1}],external_inputs:[],target_expressions:[],
}]}]});
function read(document, stamp = 0, old = new Map()) {
  const reply = { session: 'editor', revision: 10, solve_generations: [[1, {factory:2}, stamp]] };
  return solveVersions(document, reply, old);
}

test('only the published generation decides whether a solve stays current', () => {
  const doc = fixture(), before = read(doc);
  doc.projects[0].factories[0].name = 'renamed';
  doc.projects[0].settings.time_scale = 'minutes';
  doc.projects[0].factories[0].mechanics.reverse();
  assert.equal(read(doc, 0, before), before);
  // Even a byte-identical undo or a hidden inherited change invalidates it.
  const updated = read(doc, 8, before);
  assert.notEqual(updated.get(scopeKey(1,{factory:2})), before.get(scopeKey(1,{factory:2})));
  assert.equal(updated.get(scopeKey(1,{factory:2})).since, 8);
});

test('building stamps never serializes mechanisms, flows or solver inputs', () => {
  const doc = fixture();
  const factory = doc.projects[0].factories[0];
  for (const field of ['targets', 'settings', 'mechanics', 'budgets', 'external_inputs', 'target_expressions']) {
    Object.defineProperty(factory, field, {get() { throw Error(field + ' should not be read'); }});
  }
  assert.equal(read(doc, 4).get(scopeKey(1,{factory:2})).since, 4);
});

test('the ambient inventory survives numeric edits while quotes hide only exact resources', () => {
  const before = fixture().projects[0], next = structuredClone(before), table = next.factories[0];
  const stock = ['normal','rare'].map(quality=>({flow:{Entity:{id:'ore',quality}}}));
  table.targets[0].amount++;
  table.mechanics[0].enabled=false;
  table.external_inputs.push({id:6,...stock[0],penalty:0});
  for (const penalty of [0,100]) {
    table.external_inputs[0].penalty = penalty;
    assert.equal(site(before),inventoryKey(next,{factory:2},'newer'));
    assert.deepEqual(unpricedSources(stock, table.external_inputs),[stock[1]]);
  }
  table.external_inputs.pop();
  assert.deepEqual(unpricedSources(stock, table.external_inputs),stock);
});

test('the catalog binding, planet, arbitrary surfaces belong to the selected factory', () => {
  const project = fixture().projects[0], owner = project.factories[0];
  owner.settings.surface = 'mod:terra-1';
  owner.external_inputs = [
    {id:6,flow:{Entity:{id:'ore',quality:'normal'}},penalty:1},
    {id:7,flow:{Fluid:{name:'coolant',temperature:[-0.5,0]}},penalty:0},
  ];
  project.factories.push({...structuredClone(owner),id:0});
  project.universes = [{id:2}];
  const same = change => {
    const copy = structuredClone(project);
    change(copy.factories[0],copy);
    return site(project) === site(copy);
  };
  assert.equal(same((_,p) => p.id++),false);
  assert.equal(same((_,p) => p.context_id = 'other'),false);
  assert.equal(same(f => f.settings.planet = 'other'),false);
  assert.equal(same(f => f.settings.surface = 'mod:terra-2'),false);
  assert.equal(same(f => f.settings.surface = 'space-platform'),false);
  assert.equal(same(f => f.external_inputs[0].flow.Entity.quality = 'rare'),true);
  assert.equal(same(f => f.external_inputs[1].flow.Fluid.temperature[1] = 0.125),true);
  assert.equal(same(f => f.external_inputs.reverse()),true);
  assert.equal(same((f,p) => {
    f.settings = {...f.settings};
    p.factories[1].settings.planet = 'other';
    p.factories.reverse();
    p.universes[0].external_inputs = [];
  }),true);
});

test('unchanged source lists and unrelated project settings need no serialization', () => {
  const project = fixture().projects[0], owner = project.factories[0];
  owner.external_inputs = [{id:1, get flow() { throw Error('walked an unchanged list'); }}];
  const next = { ...project,
    get settings() { throw Error('read project-wide settings'); },
    get planning() { throw Error('read planning'); },
    factories:[{ ...owner, name:'renamed', get overrides() { throw Error('read local preferences'); } }],
  };
  assert.equal(site(project) === site(next),true);
});
