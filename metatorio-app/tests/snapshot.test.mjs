import test from 'node:test';
import assert from 'node:assert/strict';
import { mergeDocument, reconcileSnapshot } from '../src/lib/runtime/snapshot.ts';
import { solveVersions } from '../src/lib/runtime/solve-versions.ts';
import { mechanicFlowSettings } from '../src/lib/runtime/flow-settings.ts';

const fixture = () => ({ projects: [{ id: 1, settings: { time_scale: 'seconds', mining_productivity: 0 }, factories: [
  { id: 2, mechanics: [{ id: 3, mechanic: { type: 'recipe', modules: ['a', 'b'] } }], targets: [] },
  { id: 4, mechanics: [], targets: [] },
] }] });

test('local coefficient identity excludes display/backend/prices and retains physical project settings', () => {
  const before = { time_scale: 'seconds', solver: 'highs', orbital_transport_costs: { rocket_export_per_kg: 1 },
    mining_productivity: 0.5, reactor_neighbours: { reactor: 3 }, milestones: [], major_quality: 'normal' };
  const next = { ...before, time_scale: 'hours', solver: 'soplex', orbital_transport_costs: { rocket_export_per_kg: 262144 } };
  assert.deepEqual(mechanicFlowSettings(before), mechanicFlowSettings(next));
  for (const physical of [{ mining_productivity: 1 }, { reactor_neighbours: { reactor: 4 } }, { major_quality: 'rare' }, { milestones: ['changed'] }]) {
    assert.notDeepEqual(mechanicFlowSettings(before), mechanicFlowSettings({ ...next, ...physical }));
  }
});

test('project edits retain untouched factories and mechanics without modifying the previous document', () => {
  const before = fixture(), next = structuredClone(before), saved = structuredClone(before);
  next.projects[0].settings.mining_productivity = 0.5;
  const shared = reconcileSnapshot(before, next);
  assert.notEqual(shared, before);
  assert.notEqual(shared.projects[0].settings, before.projects[0].settings);
  assert.equal(shared.projects[0].factories, before.projects[0].factories);
  assert.deepEqual(before, saved);
  assert.deepEqual(shared.projects[0].settings, { time_scale: 'seconds', mining_productivity: 0.5 });
  assert.equal(reconcileSnapshot(shared, structuredClone(shared)), shared);
});

test('mechanic edits replace their path while retaining sibling data', () => {
  const before = fixture(), next = structuredClone(before);
  next.projects[0].factories[0].mechanics[0].mechanic.modules[1] = 'c';
  const expected = structuredClone(next), shared = reconcileSnapshot(before, next);
  assert.deepEqual(shared, expected);
  assert.notEqual(shared.projects[0].factories[0].mechanics, before.projects[0].factories[0].mechanics);
  assert.equal(shared.projects[0].factories[1], before.projects[0].factories[1]);
  assert.equal(shared.projects[0].settings, before.projects[0].settings);
  assert.deepEqual(before.projects[0].factories[0].mechanics[0].mechanic.modules, ['a', 'b']);
});

test('removal, ordering, null and type changes preserve the exact incoming JSON', () => {
  for (const [before, next] of [
    [{ a: 1, b: 2 }, { a: 1 }], [{ a: 1 }, { a: 1, b: null }],
    [[{ id: 1 }, { id: 2 }], [{ id: 2 }, { id: 1 }]],
    [{ a: [] }, { a: {} }], [{ a: [1, 2] }, { a: [1] }],
    [null, { a: 1 }], [{ a: 1 }, null], [false, 0],
    [JSON.parse('{"__proto__":{"x":1}}'), JSON.parse('{"__proto__":{"x":2}}')],
  ]) {
    const expected = structuredClone(next), saved = structuredClone(before);
    assert.deepEqual(reconcileSnapshot(before, next), expected);
    assert.deepEqual(before, saved);
  }
});

test('document updates replace the addressed row and retain all other identities', () => {
  for (const located of [false, true]) {
    const previous = fixture();
    const project = previous.projects[0];
    project.universes = [{ id: 5, mechanics: [{id: 3, mechanic: { type: 'local', location: {kind: 'space'} }}] }];
    const scope = located ? 'universes' : 'factories';
    const row = project[scope][0].mechanics[0];
    const saved = structuredClone(previous);
    const next = structuredClone(saved);
    const entry = next.projects[0][scope][0].mechanics[0];
    entry.enabled = false;
    const update = { kind: located ? 'universe-row' : 'factory-row', project: 1, base: 8,
      ...(located ? {universe: 5} : {factory: 2}), index: 0, entry: structuredClone(entry) };
    const merged = mergeDocument(previous, 8, {revision: 9, update});
    assert.deepEqual(merged, next);
    assert.deepEqual(previous, saved);
    assert.notEqual(previous, merged);
    const changed = merged.projects[0];
    assert.equal(changed[scope][0].mechanics[0].mechanic, row.mechanic);
    assert.equal(changed.settings, project.settings);
    const other = located ? 'factories' : 'universes';
    assert.equal(changed[other], project[other]);
    assert.equal(mergeDocument(merged, 9, {revision: 9, update: {kind: 'current', base: 9}}), merged);
    assert.equal(mergeDocument(merged, 9, {revision: 9, update: {kind: 'full', document: next}}), merged);
  }
});

test('session-only revisions retain the exact file and require the accepted base', () => {
  const previous = fixture();
  const update = {kind: 'revision-only', base: 5};
  const ack = {revision: 8, update};
  assert.equal(mergeDocument(previous, 5, ack), previous);
  assert.equal(mergeDocument(null, 5, ack), undefined);
  assert.equal(mergeDocument(previous, null, ack), undefined);
  assert.equal(mergeDocument(previous, 4, ack), undefined);
  for (const revision of [4, 5]) assert.equal(mergeDocument(previous, 5, {revision, update}), undefined);
  assert.equal(mergeDocument(previous, 5, {revision: 8, update: {kind:'current', base:5}}), undefined);
  const entry = {...previous.projects[0].factories[0].mechanics[0], enabled:false};
  const next = {revision:10, update:{kind:'factory-row', project:1, factory:2, index:0, base:8, entry}};
  assert.equal(mergeDocument(previous, 5, next), undefined);
  assert.equal(mergeDocument(previous, 8, next).projects[0].factories[0].mechanics[0].enabled, false);
});

test('wrong revisions, positions, IDs and scopes request a complete snapshot without mutation', () => {
  const previous = fixture(), saved = structuredClone(previous);
  const update = {kind: 'factory-row', project: 1, factory: 2, base: 5, index: 0, entry:{id: 3, enabled: false}};
  for (const patch of [
    {base: 2}, {project: 4}, {factory: 9}, {factory: 4}, {index: -1}, {index: 0.5},
    {index: 1}, {entry: {id: 6}}, {kind: 'universe-row', universe: 2}, {kind: 'current'},
  ]) {
    assert.equal(mergeDocument(previous, 5, {revision: 6, update: {...update,...patch}}), undefined);
  }
  const located = fixture();
  located.projects[0].universes = [{id: 4, mechanics: [{id: 3}]}];
  const unknown = {...update, kind: 'future-row', universe: 4};
  assert.equal(mergeDocument(located, 5, {revision: 6, update: unknown}), undefined);
  assert.equal(mergeDocument(previous, 5, {revision: 6, update: null}), undefined);
  for (const revision of [NaN, 6.5, Number.MAX_SAFE_INTEGER + 1]) {
    assert.equal(mergeDocument(previous, 5, {revision, update}), undefined);
  }
  assert.equal(mergeDocument(null, 5, {revision: 6, update}), undefined);
  assert.equal(mergeDocument(previous, null, {revision: 6, update}), undefined);
  assert.equal(mergeDocument(previous, 5, {revision: 5, update}), undefined);
  assert.equal(mergeDocument(previous, 5, {revision: 4, update: {kind:'full',document:fixture()}}), undefined);
  assert.deepEqual(previous, saved);
});

function scalarFixture() {
  const before = fixture();
  const fields = {
    targets:[{id:5, amount:5}, {id:5, amount:9}],
    external_inputs:[{id:6, penalty:6}, {id:6, penalty:12}],
    target_expressions:[
      {id:7, constant:7, terms:[{id:8, coefficient:8}, {id:8, coefficient:16}]},
      {id:7, constant:10, terms:[]},
    ],
  };
  Object.assign(before.projects[0].factories[0], fields);
  before.projects[0].universes = [{id:2, mechanics:[], ...structuredClone(fields)}];
  return before;
}

test('scalar updates copy only the addressed path, including repeated file IDs and overlapping owner IDs', () => {
  const before = scalarFixture(), saved = structuredClone(before);
  for (const [scope, table, sibling] of [
    [{factory:2}, 'factories', 'universes'], [{universe:2}, 'universes', 'factories'],
  ]) {
    for (const [kind, id, list] of [
      ['amount',5,'targets'], ['penalty',6,'external_inputs'],
      ['constant',7,'target_expressions'], ['coefficient',7,'target_expressions'],
    ]) {
      const cell = {kind, id, index:0, ...(kind === 'coefficient' ? {term_index:0,term:8} : {})};
      const update = {kind:'scalar', project:1, scope, base:1, cell, value:0};
      const after = mergeDocument(before, 1, {revision:4, update});
      const expected = structuredClone(before);
      const row = expected.projects[0][table][0][list][0];
      (kind === 'coefficient' ? row.terms[0] : row)[kind] = 0;
      assert.deepEqual(after, expected);
      const old = before.projects[0][table][0], next = after.projects[0][table][0];
      assert.equal(after.projects[0][sibling], before.projects[0][sibling]);
      assert.equal(next.mechanics, old.mechanics);
      assert.equal(next[list][1], old[list][1]);
      for (const untouched of ['targets','external_inputs','target_expressions'].filter(l => l !== list)) {
        assert.equal(next[untouched], old[untouched]);
      }
      if (kind === 'coefficient') assert.equal(next[list][0].terms[1], old[list][0].terms[1]);
      if (kind === 'constant') assert.equal(next[list][0].terms, old[list][0].terms);
    }
  }
  assert.deepEqual(before, saved);
});

test('stale scalar positions, missing terms, ambiguous scopes and invalid numbers request full sync', () => {
  const before = scalarFixture(), saved = structuredClone(before);
  const cell = {kind:'coefficient',id:7,index:0,term:8,term_index:0};
  const update = {kind:'scalar',project:1,scope:{universe:2},base:1,cell,value:4};
  for (const change of [
    {base:0}, {scope:{}}, {scope:{universe:2,factory:2}}, {scope:{factory:22}},
    {cell:{...cell,id:5}}, {cell:{...cell,index:-1}}, {cell:{...cell,term:9}},
    {cell:{...cell,term_index:2}}, {cell:{...cell,term_index:0.5}}, {cell:{...cell,kind:'future'}},
    {cell:{kind:'penalty',index:0,id:8}}, {cell:{kind:'amount',index:3,id:5}}, {value:NaN},
  ]) assert.equal(mergeDocument(before, 1, {revision:2, update:{...update,...change}}), undefined);
  assert.deepEqual(before, saved);
});

test('A → B → A preserves references while requiring a new solve stamp only for the edited scope', () => {
  const before = scalarFixture();
  const reply = {session:'x', revision:1, update:{kind:'full', document:before},
    solve_generations:{factories:[[1,2,0],[1,4,1]],universes:[[1,2,1]]}};
  const old = solveVersions(before, reply, new Map(), new Map());
  const update = {kind:'scalar',project:1,scope:{universe:2},base:1,cell:{kind:'penalty',index:0,id:6},value:6};
  const next = {...reply, revision:4, update};
  assert.equal(mergeDocument(before, 1, next), before);
  assert.equal(solveVersions(before, next, old.factories, old.universes), undefined);
  next.solve_generations = {...reply.solve_generations, universes:[[1,2,3]]};
  const fresh = solveVersions(before, next, old.factories, old.universes);
  assert.equal(fresh.factories, old.factories);
  assert.equal(fresh.universes.get('1:2').since, 3);
});
