import test from 'node:test';
import assert from 'node:assert/strict';
import { SETTINGS_CATALOG } from '../src/lib/runtime/bindings.ts';
import { DEFAULT_ORBITAL_TRANSPORT_COSTS, effectiveProject, scopeDocument, settingLabels, planningToggles, toggleSetting } from '../src/lib/runtime/project-settings.ts';
import { inventoryKey } from '../src/lib/mechanics/sources.ts';
import { scopeKey, solveVersions } from '../src/lib/runtime/solve-versions.ts';

test('the registered toggles retain their typed messages and project projections', () => {
  assert.deepEqual(settingLabels, Object.fromEntries(SETTINGS_CATALOG.map(e => [e.field, e.label])));
  const controls = SETTINGS_CATALOG.filter(e => e.toggle);
  for (const expected of ['all_accessible', 'ignore_productivity', 'preserve_existing_mechanics', 'ignore_surface_conditions']) {
    assert.ok(controls.some(e => e.field === expected));
  }
  for (const { field, toggle } of controls) {
    assert.ok(toggle.title.trim() && toggle.help.trim(), field);
    for (const value of [false, true]) assert.deepEqual(toggleSetting(field, value), { field, value });
  }
  assert.deepEqual(planningToggles, controls.filter(e => e.planning));
});

function table(id, overrides) {
  return { id, name: String(id.factory ?? id.universe), overrides, targets: [], target_expressions: [], mechanics: [], external_inputs: [],
    strict_source: true, strict_sink: false };
}
function fixture(overrides) {
  const factory = (id, values) => ({...table({factory:id}, values), settings: {planet: 'nauvis', surface: null}});
  return {
    id: 1, name: 'shop', context_id: 'game',
    settings: {
      major_quality: 'normal', quality_limit: 'rare', time_scale: 'minutes', solver: 'highs',
      all_accessible: true, milestones: [{ node: { Item: 'automation-science-pack' }, unlocked: true }],
      infinite_levels: [{ tech: 'mining-productivity-4', level: 2 }], ignore_productivity: false,
      mining_productivity: 0.4, recipe_productivity: [{ recipe: 'steel-plate', productivity: 0.1 }],
      reactor_neighbours: { 'nuclear-reactor': 2 }, orbital_transport_costs: { ...DEFAULT_ORBITAL_TRANSPORT_COSTS },
    },
    planning: {
      preserve_existing_mechanics: false, ignore_surface_conditions: false, alternative_count: 2,
      machine_preferences: [{ id: 'assembling-machine-3', quality: 'rare' }],
      process_filters: [{ provider: 'field/test', revision: 2, facets: { feed: 'wet' } }],
      orbital_links: [{ground:{kind:'planet',name:'nauvis'},platform:{kind:'space',orbit:'nauvis',site:'outpost'}}],
      enumerate_modules: [{ id: 'speed-module', quality: 'normal' }],
      enumerate_beacons: [{ strategy: 'custom', module_config: { modules: [], beacons: [] } }],
    },
    scopes: [factory(2, overrides), factory(3), table({universe:4}, structuredClone(overrides)), table({universe:5})],
  };
}
const local = [
  { field: 'all_accessible', value: false },
  { field: 'mining_productivity', value: 0 },
  { field: 'quality_limit', value: null },
  { field: 'machine_preferences', value: [] },
];

test('each registered setting overrides only its own field and scope, leaving peers on the project value', () => {
  const project = fixture();
  const replacements = {
    major_quality: 'uncommon', quality_limit: null, time_scale: 'hours', solver: 'microlp',
    all_accessible: false, milestones: [], infinite_levels: [], ignore_productivity: true,
    mining_productivity: 0, recipe_productivity: [], reactor_neighbours: {},
    orbital_transport_costs: { ...DEFAULT_ORBITAL_TRANSPORT_COSTS, item_flow_penalty_per_sec: 2 },
    preserve_existing_mechanics: true, ignore_surface_conditions: true, alternative_count: null,
    machine_preferences: [], process_filters: [], orbital_links: [], enumerate_modules: [], enumerate_beacons: [],
  };
  assert.deepEqual(Object.keys(replacements).sort(), SETTINGS_CATALOG.map(e => e.field).sort());
  for (const [field, value] of Object.entries(replacements)) {
    const owner = Object.hasOwn(project.settings, field) ? 'settings' : 'planning';
    assert.ok(Object.hasOwn(project[owner], field), field);
    assert.notDeepEqual(project[owner][field], value, field);
    const edited = fixture([{ field, value }]);
    const expected = { ...project, [owner]: { ...project[owner], [field]: value } };
    for (const [target, peer] of [[{ factory: 2 }, { factory: 3 }], [{ universe: 4 }, { universe: 5 }]]) {
      const pinned = effectiveProject(edited, scopeDocument(edited, target).overrides);
      const inherited = effectiveProject(edited, scopeDocument(edited, peer).overrides);
      for (const section of ['settings', 'planning']) {
        assert.deepEqual(pinned[section], expected[section], field);
        assert.deepEqual(inherited[section], project[section], field);
      }
    }
  }
});

test('explicit empty values mask defaults and factory edits do not mutate the project', () => {
  const project = fixture(local);
  const before = structuredClone(project);
  for (const target of [{ factory: 2 }, { universe: 4 }]) {
    const { overrides } = scopeDocument(project, target);
    const actual = effectiveProject(project, overrides);
    assert.deepEqual(actual.settings, { ...before.settings, all_accessible: false, mining_productivity: 0, quality_limit: null });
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
  const unchanged = next => [2,3].map(factory =>
    inventoryKey(project,{factory},'old') === inventoryKey(next,{factory},'new'));
  const display = structuredClone(project);
  display.inspection_settings = { 'demo.layout@1': 'null' };
  display.scopes[0].inspection_settings = { 'demo.layout@1': 'false' };
  display.scopes[2].inspection_settings = { 'missing.layout@1': '18446744073709551615' };
  assert.deepEqual(unchanged(display),[true,true]);
  const defaults = { ...project, settings: { ...project.settings, mining_productivity: 0.8 } };
  const actual = p => p.scopes.map(table => effectiveProject(p,table.overrides));
  assert.deepEqual(actual(defaults).map(p => p.settings.mining_productivity),[0,0.8,0,0.8]);
  assert.deepEqual(unchanged(defaults),[true,true]);
  const edited = fixture([...local,{field:'time_scale',value:'hours'},{field:'alternative_count',value:3},
    {field:'ignore_surface_conditions',value:true}]);
  assert.deepEqual(actual(edited).map(p => p.planning.ignore_surface_conditions),[true,false,true,false]);
  assert.deepEqual(unchanged(edited),[true,true]);
  edited.scopes[0].settings.surface = 'orbit';
  assert.deepEqual(unchanged(edited),[false,true]);
});

test('local and inherited versions come only from the accepted host publication', () => {
  const doc = { projects: [fixture(local)] };
  const reply = { session: 'shared', revision: 2 };
  assert.equal(solveVersions(doc, reply, new Map()), undefined);
  const published = n => ({ ...reply, solve_generations: [
    [1, {factory:2}, 0], [1, {factory:3}, n], [1, {universe:4}, 0], [1, {universe:5}, n],
  ] });
  const before = solveVersions(doc, published(0), new Map());
  const after = solveVersions(doc, published(2), before);
  for (const [type, localId, inheritedId] of [['factory', 2, 3], ['universe', 4, 5]]) {
    const local = scopeKey(1,{[type]:localId});
    assert.equal(after.get(local), before.get(local));
    assert.equal(after.get(scopeKey(1,{[type]:inheritedId})).since,2);
  }
  assert.equal(solveVersions(doc, {...published(2), session:''}, new Map()), undefined);
});
