import test from 'node:test';
import assert from 'node:assert/strict';
import { mergeDocument, reconcileSnapshot } from '../src/lib/runtime/snapshot.ts';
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
