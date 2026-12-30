import test from 'node:test';
import assert from 'node:assert/strict';
import { mergeDocument, reconcileSnapshot } from '../src/lib/runtime/snapshot.ts';
import { solveVersions, scopeKey } from '../src/lib/runtime/solve-versions.ts';
import { mechanicFlowSettings } from '../src/lib/runtime/flow-settings.ts';

const empty = () => ({mechanics:[], targets:[], external_inputs:[], target_expressions:[]});
const fixture = () => ({ projects: [{ id: 1, settings: { time_scale: 'seconds', mining_productivity: 0 }, universes: [], factories: [
  { ...empty(), id: 2, settings:{}, mechanics: [{ id: 3, mechanic: { type: 'recipe', modules: ['a', 'b'] } }] },
  { ...empty(), id: 4, settings:{} },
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
    project.universes = [{ ...empty(), id: 5, mechanics: [{id: 3, location:{kind:'space'}, mechanic:{type:'recipe'}}] }];
    const scope = located ? 'universes' : 'factories';
    const row = project[scope][0].mechanics[0];
    const saved = structuredClone(previous);
    const next = structuredClone(saved);
    const entry = next.projects[0][scope][0].mechanics[0];
    entry.enabled = false;
    const update = { kind: 'row', project: 1, base: 8,
      scope: located ? {universe: 5} : {factory: 2}, index: 0, entry: structuredClone(entry) };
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
  const next = {revision:10, update:{kind:'row', project:1, scope:{factory:2}, index:0, base:8, entry}};
  assert.equal(mergeDocument(previous, 5, next), undefined);
  assert.equal(mergeDocument(previous, 8, next).projects[0].factories[0].mechanics[0].enabled, false);
});

test('wrong revisions, positions, IDs and scopes request a complete snapshot without mutation', () => {
  const previous = fixture(), saved = structuredClone(previous);
  const update = {kind: 'row', project: 1, scope:{factory: 2}, base: 5, index: 0, entry:{id: 3, enabled: false}};
  for (const patch of [
    {base: 2}, {project: 4}, {scope: {factory: 9}}, {scope: {factory: 4}}, {index: -1}, {index: 0.5},
    {index: 1}, {entry: {id: 6}}, {scope:{universe:2}}, {scope:{factory:2,universe:2}}, {entry:{...update.entry,location:{kind:'space'}}}, {kind: 'current'},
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
  const before = flowFixture();
  const {factories, universes} = before.projects[0];
  for (const owner of [factories[0], universes[0]]) {
    owner.external_inputs[0].penalty = 6;
    const first = owner.target_expressions[0];
    owner.target_expressions.push({id:8, constant:10, terms:[{...first.terms[0], coefficient:2}]});
  }
  return before;
}

test('scalar updates copy only the addressed path across overlapping owner, table and term IDs', () => {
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
    {cell:{...cell,id:5}}, {cell:{...cell,index:-1}}, {cell:{...cell,index:1}}, {cell:{...cell,term:9}},
    {cell:{...cell,term_index:1}}, {cell:{...cell,term_index:2}}, {cell:{...cell,term_index:0.5}}, {cell:{...cell,kind:'future'}},
    {cell:{kind:'penalty',index:0,id:8}}, {cell:{kind:'amount',index:3,id:5}}, {value:NaN},
  ]) assert.equal(mergeDocument(before, 1, {revision:2, update:{...update,...change}}), undefined);
  assert.deepEqual(before, saved);
});

test('A → B → A preserves references while requiring a new solve stamp only for the edited scope', () => {
  const before = scalarFixture();
  const reply = {session:'x', revision:1, update:{kind:'full', document:before},
    solve_generations:[[1,{factory:2},0],[1,{factory:4},1],[1,{universe:2},1]]};
  const old = solveVersions(before, reply, new Map());
  const update = {kind:'scalar',project:1,scope:{universe:2},base:1,cell:{kind:'penalty',index:0,id:6},value:6};
  const next = {...reply, revision:4, update};
  assert.equal(mergeDocument(before, 1, next), before);
  assert.equal(solveVersions(before, next, old), undefined);
  next.solve_generations = [[1,{factory:2},0],[1,{factory:4},1],[1,{universe:2},3]];
  const fresh = solveVersions(before, next, old);
  assert.equal(fresh.get(scopeKey(1,{factory:2})), old.get(scopeKey(1,{factory:2})));
  assert.equal(fresh.get(scopeKey(1,{universe:2})).since, 3);
});

function flowFixture() {
  const doc = fixture();
  const lists = at => ({
    targets: ['Heat', 'Heat'].map((flow, i) => ({ id:5 + i, flow, ...at(0), amount:i - 1 })),
    external_inputs: ['Electricity', 'Heat'].map((flow, i) => ({ id:6 + i, flow, ...at(i), penalty:i })),
    target_expressions: [{ id:7, constant:5, terms:['Heat', 'Electricity'].map(
      (flow, i) => ({ id:8 + i, flow, ...at(i), coefficient:8 * (i + 1) })
    ) }],
  });
  Object.assign(doc.projects[0].factories[0], lists(() => ({})));
  doc.projects[0].universes = [{ id:2, mechanics:[], ...lists(i =>
    ({ location:i ? {kind:'planet', name:'retired-planet'} : {kind:'space'} })) }];
  return doc;
}

function tableReply(update, revision, stamp = revision) {
  return { revision, update, session:'x', solve_generations:[
    [1,{factory:2},update.scope?.factory === 2 ? stamp : 0],[1,{factory:4},0],
    [1,{universe:2},update.scope?.universe === 2 ? stamp : 0],
  ]};
}

test('full publications reject repeated sibling IDs but allow reuse across parents and tables', () => {
  const doc = flowFixture();
  const factory = doc.projects[0].factories[0];
  const universe = doc.projects[0].universes[0];
  // Reusing 0 and the same term ID under different parents is unambiguous.
  factory.targets[0].id = 0;
  universe.targets[0].id = 0;
  factory.target_expressions.push({...structuredClone(factory.target_expressions[0]), id: 15});
  const full = (document, previous = null) => mergeDocument(previous, null, {
    revision:1, update:{kind:'full', document},
  });
  const before = full(structuredClone(doc));
  assert.deepEqual(before, doc);
  for (const select of [
    d => d.projects,
    d => d.projects[0].factories,
    d => d.projects[0].universes,
    d => d.projects[0].factories[0].mechanics,
    d => d.projects[0].factories[0].targets,
    d => d.projects[0].universes[0].external_inputs,
    d => d.projects[0].universes[0].target_expressions,
    d => d.projects[0].factories[0].target_expressions[1].terms,
  ]) {
    const invalid = structuredClone(doc);
    const siblings = select(invalid);
    siblings.push(structuredClone(siblings[0]));
    assert.equal(full(invalid, before), undefined);
  }
  assert.deepEqual(before, doc);
});

test('full updates follow each owner across sibling moves, removal and undo without disturbing a draft', () => {
  const doc = flowFixture(), selected = doc.projects[0];
  selected.factories = [selected.factories[0]];
  selected.settings.milestones = [{ node: 'start' }];
  for (const group of ['factories','universes']) {
    const local = selected[group][0];
    local.overrides = [{field:'quality_limit', value:null}];
    local.budgets = [{metric:'cost', max:100}];
    selected[group].unshift({...structuredClone(local), id:0, budgets:[{metric:'cost',max:70}]});
  }
  const sibling = structuredClone(selected);
  sibling.id = 9;
  sibling.factories[1].budgets[0].max = 1;
  doc.projects.unshift(sibling);
  const saved = structuredClone(doc);
  const full = (old, incoming) => mergeDocument(old, 3, {
    revision:4, update:{kind:'full', document:structuredClone(incoming)},
  });
  const reordered = structuredClone(doc);
  reordered.projects.reverse();
  for (const group of ['factories','universes']) reordered.projects[0][group].reverse();
  const moved = full(doc, reordered);
  assert.deepEqual(moved, reordered);
  assert.equal(moved.projects[1], sibling);
  assert.equal(moved.projects[0].settings, selected.settings);
  for (const group of ['factories','universes']) {
    const current = moved.projects[0][group].find(row=>row.id === 2);
    assert.equal(current.budgets, selected[group][1].budgets);
    assert.equal(current, selected[group][1]);
    assert.notEqual(current, sibling[group][1]);
  }
  const removed = structuredClone(doc);
  removed.projects.shift();
  for (const group of ['factories','universes']) removed.projects[0][group].shift();
  const after = full(doc, removed);
  const restored = full(after, doc);
  assert.deepEqual(restored, saved);
  assert.deepEqual(doc, saved);
  for (const group of ['factories','universes']) {
    assert.equal(after.projects[0][group][0], selected[group][1]);
    assert.equal(restored.projects[1][group][1], selected[group][1]);
    // Re-creating the deleted owner cannot borrow another scope's data.
    assert.notEqual(restored.projects[1][group][0].overrides, selected[group][1].overrides);
  }
  const changed = structuredClone(removed);
  changed.projects[0].settings.milestones.push({node:'next'});
  changed.projects[0].factories[0].budgets[0].max = 5;
  delete changed.projects[0].universes[0].overrides;
  const latest = full(doc, changed);
  assert.deepEqual(latest, changed);
  assert.notEqual(latest.projects[0].settings, selected.settings);
  assert.notEqual(latest.projects[0].factories[0].budgets, selected.factories[1].budgets);
  assert.equal(latest.projects[0].universes[0].budgets, selected.universes[1].budgets);
});

test('only known World siblings align by ID, within their own parent, independently of solve stamps', () => {
  const doc = flowFixture(), owner = doc.projects[0].factories[0];
  owner.mechanics.push({id:4, mechanic:{type:'mining'}});
  owner.target_expressions.push({...structuredClone(owner.target_expressions[0]), id:15});
  // Opaque data may contain ID-like fields, repeated IDs and arbitrary array order.
  const data = [{id:1,n:'a'}, {id:1,n:'b'}, {id:7,n:'c'}];
  owner.extra = { mechanics:structuredClone(data) };
  const wire = structuredClone(doc), next = wire.projects[0].factories[0];
  next.mechanics.reverse();
  next.targets.reverse();
  next.external_inputs.reverse();
  next.target_expressions.reverse();
  next.target_expressions[1].terms.reverse();
  next.extra.mechanics.reverse();
  const initial = tableReply({kind:'full', document:doc}, 1);
  const before = solveVersions(doc, initial, new Map());
  const reply = {...initial, revision:4, update:{kind:'full',document:structuredClone(wire)},
    solve_generations:[[1,{factory:2},4],[1,{factory:4},0],[1,{universe:2},0]]};
  const shared = mergeDocument(doc, 1, reply);
  assert.deepEqual(shared, wire);
  const current = shared.projects[0].factories[0];
  for (const list of ['mechanics','targets','external_inputs','target_expressions']) {
    assert.equal(current[list][0], owner[list][1]);
  }
  assert.equal(current.target_expressions[1].terms[1], owner.target_expressions[0].terms[0]);
  assert.notEqual(current.extra.mechanics[0], owner.extra.mechanics[2]);
  const versions = solveVersions(shared, reply, before);
  assert.equal(versions.get(scopeKey(1,{factory:2})).since, 4);
  assert.equal(versions.get(scopeKey(1,{universe:2})), before.get(scopeKey(1,{universe:2})));
});

test('even a fresh solve stamp cannot publish ambiguous table or term IDs', () => {
  const doc = flowFixture();
  for (const [owner, group] of [['factory','factories'], ['universe','universes']]) {
    for (const name of ['targets', 'external_inputs', 'target_expressions', 'terms']) {
      const key = name === 'terms' ? 'target_expressions' : name;
      const rows = structuredClone(doc.projects[0][group][0][key]);
      const siblings = name === 'terms' ? rows[0].terms : rows;
      if (siblings.length === 1) siblings.push(structuredClone(siblings[0]));
      siblings[1].id = siblings[0].id;
      const update = {kind:'table', project:1, scope:{[owner]:2}, base:1, table:{[key]:rows}};
      assert.equal(mergeDocument(doc, 1, tableReply(update, 2)), undefined);
    }
  }
});

test('flow table replacements preserve repeated demands and share untouched lists and production rows', () => {
  const before = flowFixture(), saved = structuredClone(before);
  for (const [owner, group, other] of [['factory','factories','universes'], ['universe','universes','factories']]) {
    const original = before.projects[0][group][0];
    for (const name of ['targets', 'external_inputs', 'target_expressions']) {
      const expected = structuredClone(before);
      const rows = expected.projects[0][group][0][name];
      if (name === 'targets') rows.shift(); // same resource, distinct target rows
      if (name === 'external_inputs') rows[1].penalty = 12;
      if (name === 'target_expressions') rows[0].terms[1].coefficient = -4;
      const update = {kind:'table', project:1, scope:{[owner]:2}, base:7,
        table:{ [name]:structuredClone(rows) }};
      assert.equal(mergeDocument(before, 7, tableReply(structuredClone(update), 11, 4)), undefined);
      const after = mergeDocument(before, 7, tableReply(update, 11));
      assert.deepEqual(after, expected);
      assert.equal(after.projects[0][other], before.projects[0][other]);
      const scope = after.projects[0][group][0];
      for (const key of ['mechanics', 'targets', 'external_inputs', 'target_expressions']) {
        if (key !== name) assert.equal(scope[key], original[key]);
      }
      if (name === 'external_inputs') assert.equal(scope[name][0], original[name][0]);
      if (name === 'target_expressions') assert.equal(scope[name][0].terms[0], original[name][0].terms[0]);
      const undo = {...update, base:11, table:{[name]:structuredClone(original[name])}};
      assert.deepEqual(mergeDocument(after, 11, tableReply(undo, 12)), saved);
    }
  }
  assert.deepEqual(before, saved);
});

test('malformed, mixed, late or mislocated flow tables require a full sync', () => {
  const before = flowFixture(), saved = structuredClone(before);
  const row = {id:7, amount:0, flow:'Heat'};
  const update = {kind:'table', base:1, project:1, scope:{factory:2}, table:{targets:[row]}};
  const merge = change => mergeDocument(before, 1, tableReply({...update, ...change}, 2));
  assert.equal(mergeDocument(before, 1, {revision:2, update}), undefined);
  for (const change of [
    {base:0}, {scope:{factory:3}}, {project:4}, {scope:{universe:2}},
    {scope:{}}, {scope:null}, {scope:{factory:2, universe:2}},
    {kind:'future'}, {table:null}, {table:{}}, {table:{mechanics:[]}},
    {table:{targets:[], external_inputs:[]}}, {table:{targets:{}}}, {table:{targets:[null]}},
    ...[{id:-1}, {id:0.2}, {amount:null}, {flow:{}}, {flow:{flow:'Heat',location:{kind:'space'}}}].map(
      changes => ({table:{targets:[{...row,...changes}]}})
    ),
    {table:{external_inputs:[{id:1, flow:'Electricity', penalty:NaN}]}},
    ...[null, [null], [{id:7, coefficient:-Infinity, flow:'Heat'}], [{id:7, coefficient:1}]].map(
      terms => ({table:{target_expressions:[{id:2, constant:1, terms}]}})
    ),
  ]) assert.equal(merge(change), undefined);
  for (const location of [null, {kind:'planet'}, {kind:'planet',name:2}, {kind:'future'}]) {
    assert.equal(merge({scope:{universe:2}, table:{targets:[{...row,location}]}}), undefined);
  }
  assert.deepEqual(before, saved);
});

test('full and table replies enforce the same site for targets, inputs and individual expression terms', () => {
  const before = flowFixture(), saved = structuredClone(before);
  const full = (previous, document) => mergeDocument(previous, previous ? 1 : null,
    {revision:2, update:{kind:'full', document:structuredClone(document)}});
  assert.deepEqual(full(null, before), before);
  for (const [scope, group] of [[{factory:2},'factories'], [{universe:2},'universes']]) {
    for (const name of ['targets','external_inputs','target_expressions']) {
      for (const nested of [false,true]) {
        const document = structuredClone(before), rows = document.projects[0][group][0][name];
        const row = name === 'target_expressions' ? rows[0].terms[1] : rows[1];
        if (nested) row.flow = {location:{kind:'space'}, flow:row.flow};
        else if ('universe' in scope) delete row.location;
        else row.location = {kind:'space'};
        const update = {kind:'table', base:1, project:1, scope, table:{[name]:rows}};
        assert.equal(mergeDocument(before, 1, tableReply(update, 2)), undefined);
        assert.equal(full(null, document), undefined);
        assert.equal(full(before, document), undefined);
      }
    }
  }
  assert.deepEqual(before, saved);
});

test('order-only flow tables keep the previous solve while a numerical edit requires a fresh generation', () => {
  const doc = flowFixture();
  const initial = {session:'x', revision:2, update:{kind:'full',document:doc},
    solve_generations:[[1,{factory:2},0],[1,{factory:4},1],[1,{universe:2},2]]};
  const old = solveVersions(doc, initial, new Map());
  const list = doc.projects[0].universes[0].external_inputs;
  const update = {kind:'table', project:1, scope:{universe:2}, base:2,
    table:{external_inputs:structuredClone(list).reverse()}};
  const reply = {...initial, revision:4, update};
  const changed = mergeDocument(doc, 2, reply);
  const versions = variant => solveVersions(changed, variant, old);
  const kept = versions(reply);
  assert.deepEqual(changed.projects[0].universes[0].external_inputs, [...list].reverse());
  assert.equal(changed.projects[0].universes[0].external_inputs[1], list[0]);
  assert.equal(kept.get(scopeKey(1,{universe:2})), old.get(scopeKey(1,{universe:2})));
  const fake = structuredClone(reply);
  fake.update.table.external_inputs[0].penalty++;
  assert.equal(mergeDocument(doc, 2, fake), undefined);
  const relocated = structuredClone(reply);
  relocated.update.table.external_inputs[0].location = {kind:'space'};
  assert.equal(mergeDocument(doc, 2, relocated), undefined);
  assert.equal(versions({...reply, solve_generations:[[1,{factory:2},0],[1,{factory:4},1],[1,{universe:2},1]]}), undefined);
  // A coalesced edit and undo can advance the stamp even when the
  // result looks like a simple permutation.
  const fresh = [[1,{factory:2},0],[1,{factory:4},1],[1,{universe:2},4]];
  const moved = mergeDocument(doc, 2, {...relocated, solve_generations:fresh}).projects[0].universes[0].external_inputs;
  assert.deepEqual(moved[0], {...list[1], location:{kind:'space'}});
  assert.equal(moved[1], list[0]);
  assert.equal(list[1].location.kind, 'planet');
  assert.deepEqual(mergeDocument(doc, 2, {...structuredClone(reply), solve_generations:fresh}), changed);
  const advanced = versions({...reply,solve_generations:fresh});
  assert.equal(advanced.get(scopeKey(1,{universe:2})).since, 4);
  assert.equal(advanced.get(scopeKey(1,{factory:2})), old.get(scopeKey(1,{factory:2})));
});

test('table ABA and nested reorders preserve membership within each expression only', () => {
  const doc = flowFixture(), scope = doc.projects[0].factories[0];
  const table = (list, rows, stamp) => tableReply({
    kind:'table', base:1, project:1, scope:{factory:2}, table:{[list]:structuredClone(rows)},
  }, 4, stamp);
  const expression = scope.target_expressions[0];
  const reversed = [{...expression, terms:[...expression.terms].reverse()}];
  const ordered = mergeDocument(doc, 1, table('target_expressions', reversed, 1));
  assert.deepEqual(ordered.projects[0].factories[0].target_expressions, reversed);
  const other = {...expression, id:15, terms:expression.terms.map(t => ({...t, coefficient:t.coefficient+5}))};
  scope.target_expressions.push(other);
  const moved = mergeDocument(doc, 1, table('target_expressions', [other, ...reversed], 1));
  const expressions = moved.projects[0].factories[0].target_expressions;
  assert.equal(expressions[0], other);
  assert.equal(expressions[1].terms[1], expression.terms[0]);
  assert.equal(expressions[1].terms[0], expression.terms[1]);
  // Equal term IDs in two different expressions must never allow a swap.
  const swapped = [{...expression, terms:other.terms}, {...other, terms:expression.terms}];
  assert.equal(mergeDocument(doc, 1, table('target_expressions', swapped, 1)), undefined);
  const transferred = [{...expression, terms:[]}, other];
  assert.equal(mergeDocument(doc, 1, table('target_expressions', transferred, 1)), undefined);

  const [a,b] = scope.targets, c = {...a, id:7};
  scope.targets.push(c);
  assert.deepEqual(mergeDocument(doc, 1, table('targets', [b,a,c], 1)).projects[0].factories[0].targets, [b,a,c]);
  assert.equal(mergeDocument(doc, 1, table('targets', [a,b,b], 1)), undefined);
  assert.equal(mergeDocument(doc, 1, table('targets', [a,b,{...c,id:10}], 1)), undefined);
  assert.equal(mergeDocument(doc, 1, table('targets', [], 1)), undefined);
  assert.deepEqual(mergeDocument(doc, 1, table('targets', [], 4)).projects[0].factories[0].targets, []);

  const aba = table('targets', scope.targets, 4);
  assert.equal(mergeDocument(doc, 1, aba), doc);
  const old = solveVersions(doc, {...table('targets', scope.targets, 1), revision:1, update:{kind:'full', document:doc}},
    new Map());
  const now = solveVersions(doc, aba, old);
  assert.equal(now.get(scopeKey(1,{factory:2})).since, 4);
  assert.equal(now.get(scopeKey(1,{universe:2})), old.get(scopeKey(1,{universe:2})));
});
