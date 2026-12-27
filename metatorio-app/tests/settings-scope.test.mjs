import test from 'node:test';
import assert from 'node:assert/strict';
import { SETTINGS_CATALOG } from '../src/lib/runtime/bindings.ts';
import { effectiveProject, scopeDocument, settingLabels, planningToggles, toggleSetting } from '../src/lib/runtime/project-settings.ts';
import { factoryImplicitSignature, factorySolveSignatures } from '../src/lib/mechanics/factory-signature.ts';
import { universeSolveSignatures } from '../src/lib/mechanics/universe-signature.ts';
import { solveVersions } from '../src/lib/runtime/solve-versions.ts';

test('the registered toggles retain their typed messages and project projections', () => {
  assert.deepEqual(Object.keys(settingLabels), SETTINGS_CATALOG.map(e => e.field));
  assert.deepEqual(toggleSetting('all_accessible', false), { 'set-all-accessible': { enabled: false } });
  assert.deepEqual(toggleSetting('ignore_productivity', true), { 'set-ignore-productivity': { ignore: true } });
  assert.deepEqual(toggleSetting('preserve_existing_mechanics', true),
    { planning: { 'set-preserve-existing-mechanics': { preserve: true } } });
  assert.deepEqual(toggleSetting('ignore_surface_conditions', false),
    { planning: { 'set-ignore-surface-conditions': { ignore: false } } });
  for (const { field, toggle } of planningToggles) {
    const project = effectiveProject(fixture(), [{ field, value: true }]);
    assert.equal(project.planning[field], true);
    assert.equal(Object.hasOwn(project.settings, field), false);
    assert.ok(toggle.on.planning && toggle.off.planning);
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

test('only effective numeric changes invalidate scoped solves and implicit sources', () => {
  const signatures = project => {
    const doc = { projects: [project] };
    return [
      ...factorySolveSignatures(doc).values(), ...universeSolveSignatures(doc).values(),
      factoryImplicitSignature(doc, 1, 2), factoryImplicitSignature(doc, 1, 3),
    ];
  };
  const project = fixture(local);
  const initial = signatures(project);
  const defaults = { ...project, settings: { ...project.settings, mining_productivity: 0.8 } };
  assert.deepEqual(signatures(defaults).map((s, i) => s !== initial[i]), [false, true, false, true, false, true]);
  const changed = values => signatures(fixture([...local, ...values])).map((s, i) => s !== initial[i]);
  assert.deepEqual(changed([{ field: 'time_scale', value: 'hours' }, { field: 'alternative_count', value: 3 }]),
    [false, false, false, false, false, false]);
  assert.deepEqual(changed([{ field: 'ignore_surface_conditions', value: true }]),
    [true, false, true, false, true, false]);
});

test('an untracked refresh respects a newer notification only in changed scopes', () => {
  const project = fixture(local);
  const reply = { session: 'shared', revision: 0, update: { kind: 'full', tracked: false } };
  const before = solveVersions({ projects: [project] }, reply, new Map(), new Map());
  const changed = { ...project, settings: { ...project.settings, mining_productivity: 0.8 } };
  for (const revision of [0, 2]) {
    const after = solveVersions({ projects: [changed] }, { ...reply, revision }, before.factories, before.universes, 2);
    for (const [type, localId, inheritedId] of [['factories', 2, 3], ['universes', 4, 5]]) {
      assert.equal(after[type].get(`1:${localId}`), before[type].get(`1:${localId}`));
      assert.equal(after[type].get(`1:${inheritedId}`).since, 2);
    }
  }
  const generations = { factories: [[1, 2, 0], [1, 3, 2]], universes: [[1, 4, 0], [1, 5, 2]] };
  const tracked = solveVersions({ projects: [changed] }, { ...reply, revision: 2, solve_generations: generations },
    before.factories, before.universes, 10);
  assert.equal(tracked.factories.get('1:3').since, 2, 'Rust generations are authoritative');
  assert.equal(tracked.universes.get('1:4').since, 0);
});
