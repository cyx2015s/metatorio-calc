import test from 'node:test';
import assert from 'node:assert/strict';
import { SETTINGS_CATALOG } from '../src/lib/runtime/bindings.ts';
import { effectiveProject, scopeDocument, settingLabels, planningToggles, toggleSetting } from '../src/lib/runtime/project-settings.ts';
import { sameImplicitSources } from '../src/lib/mechanics/factory-signature.ts';
import { solveVersions } from '../src/lib/runtime/solve-versions.ts';

test('the registered toggles retain their typed messages and project projections', () => {
  assert.deepEqual(Object.keys(settingLabels), SETTINGS_CATALOG.map(e => e.field));
  const controls = SETTINGS_CATALOG.filter(e => e.toggle);
  for (const expected of ['all_accessible', 'ignore_productivity', 'preserve_existing_mechanics', 'ignore_surface_conditions']) {
    assert.ok(controls.some(e => e.field === expected));
  }
  for (const { field, toggle } of controls) {
    assert.deepEqual(Object.keys(toggle).sort(), ['help', 'title']);
    for (const value of [false, true]) assert.deepEqual(toggleSetting(field, value), { field, value });
  }
  for (const { field } of planningToggles) {
    const project = effectiveProject(fixture(), [{ field, value: true }]);
    assert.equal(project.planning[field], true);
    assert.equal(Object.hasOwn(project.settings, field), false);
  }
});

function factory(id, overrides) {
  return { id, overrides, settings: { planet: 'nauvis' }, targets: [], target_expressions: [], mechanics: [], external_inputs: [] };
}
function fixture(overrides) {
  return {
    id: 1,
    settings: { all_accessible: true, mining_productivity: 0.4, quality_limit: 'rare', time_scale: 'minutes' },
    planning: { ignore_surface_conditions: false, machine_preferences: [{ id: 'mill', quality: 'rare' }] },
    factories: [factory(2, overrides), factory(3)],
    universes: [factory(4, structuredClone(overrides)), factory(5)],
  };
}
const local = [
  { field: 'all_accessible', value: false },
  { field: 'mining_productivity', value: 0 },
  { field: 'quality_limit', value: null },
  { field: 'machine_preferences', value: [] },
];

test('explicit empty values mask defaults and factory edits do not mutate the project', () => {
  assert.equal(Object.keys(settingLabels).length, 18);
  const project = fixture(local);
  const before = structuredClone(project);
  for (const target of [{ factory: 2 }, { universe: 4 }]) {
    const { overrides } = scopeDocument(project, target);
    const actual = effectiveProject(project, overrides);
    assert.deepEqual(actual.settings, {
      all_accessible: false, mining_productivity: 0, quality_limit: null, time_scale: 'minutes',
    });
    assert.deepEqual(actual.planning.machine_preferences, []);
    assert.equal(effectiveProject({ ...project }, overrides).planning, actual.planning);
    const edited = { ...project, settings: { ...project.settings, mining_productivity: 0.8 } };
    assert.equal(effectiveProject(edited, overrides).settings, actual.settings, 'no change to local coefficients');
    assert.equal(effectiveProject(edited, []).settings.mining_productivity, 0.8);
  }
  assert.equal(effectiveProject(project), project);
  assert.deepEqual(project, before);
});

test('a local unlimited candidate set masks later project limits in both factory kinds', () => {
  const project = fixture([{ field: 'alternative_count', value: null }]);
  project.planning.alternative_count = 2;
  const changed = { ...project, planning: { ...project.planning, alternative_count: 7 } };
  for (const [local, inherited] of [[{ factory: 2 }, { factory: 3 }], [{ universe: 4 }, { universe: 5 }]]) {
    const pinned = scopeDocument(project, local).overrides;
    const before = effectiveProject(project, pinned);
    assert.equal(before.planning.alternative_count, null);
    assert.equal(effectiveProject(changed, pinned).planning, before.planning);
    assert.equal(effectiveProject(changed, scopeDocument(changed, inherited).overrides).planning.alternative_count, 7);
    assert.equal(effectiveProject(changed, []).planning.alternative_count, 7);
  }
});

test('inherited productivity and local surface-condition policy change production, not natural source identities', () => {
  const project = fixture(local);
  const unchanged = next => [2,3].map(id => sameImplicitSources(project,next,id));
  const display = structuredClone(project);
  display.inspection_settings = { 'demo.layout@1': 'null' };
  display.factories[0].inspection_settings = { 'demo.layout@1': 'false' };
  display.universes[0].inspection_settings = { 'missing.layout@1': '18446744073709551615' };
  assert.deepEqual(unchanged(display),[true,true]);
  const defaults = { ...project, settings: { ...project.settings, mining_productivity: 0.8 } };
  const actual = p => p.factories.map(f => effectiveProject(p,f.overrides));
  assert.deepEqual(actual(defaults).map(p => p.settings.mining_productivity),[0,0.8]);
  assert.deepEqual(unchanged(defaults),[true,true]);
  const edited = fixture([...local,{field:'time_scale',value:'hours'},{field:'alternative_count',value:3},
    {field:'ignore_surface_conditions',value:true}]);
  assert.deepEqual(actual(edited).map(p => p.planning.ignore_surface_conditions),[true,false]);
  assert.deepEqual(unchanged(edited),[true,true]);
  edited.factories[0].settings.surface = 'orbit';
  assert.deepEqual(unchanged(edited),[false,true]);
});

test('local and inherited versions come only from the accepted host publication', () => {
  const doc = { projects: [fixture(local)] };
  const reply = { session: 'shared', revision: 2 };
  assert.equal(solveVersions(doc, reply, new Map(), new Map()), undefined);
  const published = n => ({ ...reply, solve_generations: {
    factories: [[1, 2, 0], [1, 3, n]], universes: [[1, 4, 0], [1, 5, n]],
  } });
  const before = solveVersions(doc, published(0), new Map(), new Map());
  const after = solveVersions(doc, published(2), before.factories, before.universes);
  for (const [type, localId, inheritedId] of [['factories', 2, 3], ['universes', 4, 5]]) {
    assert.equal(after[type].get(`1:${localId}`), before[type].get(`1:${localId}`));
    assert.equal(after[type].get(`1:${inheritedId}`).since, 2);
  }
  assert.equal(solveVersions(doc, {...published(2), session:''}, new Map(), new Map()), undefined);
});
