import test from 'node:test';
import assert from 'node:assert/strict';
import { scopeResource } from '../src/lib/runtime/scope.ts';
import { createExternalInputShortcuts, DISABLED_RESOURCE_PENALTY, displayedCost, internalCost } from '../src/lib/external-input-shortcuts.ts';
import { sourceKey } from '../src/lib/flow-key.ts';

const free = [{flow: 'Electricity', penalty: 0}, {flow: 'Heat', penalty: 0}];
const freePrices = location => free.map(({flow, penalty}) => ({resource:{flow, location}, penalty}));

function harness(inputs = [], kind = 'factory') {
  const factory = {external_inputs: inputs}, calls = [];
  const scope = {project: 1, target: {[kind]: 2}};
  const host = {
    getFactory: ({project, target}) => project === 1 && target[kind] === 2 ? factory : null,
    async send(message, expected) {
      assert.equal(message.scope, 'edit');
      assert.deepEqual(message.action.target, {[kind]: 2});
      assert.equal(message.action.project, 1);
      const {prices} = message.action.action['external-input']['set-prices'];
      calls.push({prices, expected});
    },
  };
  return {factory, calls, host, scope, commands: createExternalInputShortcuts(host, scope)};
}

test('free energy submits one atomic price update until the published sources are free', async () => {
  for (const inputs of [[], [{id: 3, flow: 'Electricity', penalty: 7}, {id: 4, flow: 'Heat', penalty: 0}]]) {
    const h = harness(inputs);
    await h.commands.addFreeEnergy();
    h.factory.external_inputs = free;
    assert.equal(h.commands.hasFreeEnergy(), true);
    await h.commands.addFreeEnergy();
    assert.deepEqual(h.calls.map(c => c.prices), [freePrices(null)]);
  }
});

test('prices use heat grades, fuel category sets and burnt slots', async () => {
  const hot = {id: 5, flow: {HeatAt: {temperature: 500}}, penalty: 7};
  const h = harness([{id: 3, flow: 'Electricity', penalty: 0}, hot]);
  assert.equal(h.commands.hasFreeEnergy(), false);
  h.factory.external_inputs.push({id: 4, flow: 'HeatSupply', penalty: 0});
  await h.commands.addFreeEnergy();
  assert.equal(h.commands.hasFreeEnergy(), true);
  assert.deepEqual(h.calls, []);
  const fuel = (category, has_burnt_result = true) => sourceKey({ItemFuel: {category, has_burnt_result}});
  assert.equal(fuel(['a', 'b']), fuel(['b', 'a', 'b']));
  assert.notEqual(fuel(['a']), fuel(['b', 'a']));
  assert.notEqual(fuel(['a', 'b']), fuel(['a', 'b'], false));
});

test('a universe price change is atomic, guarded and bound to exactly one location', async () => {
  const location = {kind: 'planet', name: 'nauvis'}, elsewhere = {kind: 'space'};
  const h = harness(free.map((input, id) => ({...input, location: elsewhere, id})), 'universe');
  const {commands} = h;
  const guard = {project: 1, revision: 9, session: 'test', context_generation: 1};
  assert.equal(commands.hasFreeEnergy(elsewhere), true);
  assert.equal(commands.hasFreeEnergy(location), false);
  await assert.rejects(commands.addFreeEnergy(), /地点/);
  await commands.addFreeEnergy(location, guard);
  assert.deepEqual(h.calls, [{prices: freePrices(location), expected: guard}]);
});

test('price conversion handles MW, time scales and numeric limits without silently making a source free', () => {
  const water = {Fluid: {name: 'water', temperature: [15, 100]}};
  assert.equal(internalCost(water, 1.5, 'minutes'), 90);
  assert.equal(internalCost('HeatSupply', 1.5, 'minutes'), 1.5e-6);
  assert.equal(internalCost('Electricity', 0, 'seconds'), 0);
  assert.equal(internalCost('Electricity', Number.MIN_VALUE, 'seconds'), null);
  assert.equal(internalCost(water, Number.MAX_VALUE, 'hours'), null);
  assert.equal(displayedCost(water, 1e-12, 'minutes').value, 1e-12 / 60);
  assert.equal(displayedCost(water, Number.MIN_VALUE, 'hours').internal, true);
  assert.equal(displayedCost('Heat', Number.MAX_VALUE, 'minutes').internal, true);
});

test('resource suppression uses a finite internal cost and exact quality/temperature identities', async () => {
  const water = temperature => ({Fluid: {name: 'water', temperature}});
  const h = harness([
    {id: 3, flow: {Item: {id: 'ice', quality: 'rare'}}, penalty: DISABLED_RESOURCE_PENALTY},
    {id: 4, flow: water([15, 15]), penalty: DISABLED_RESOURCE_PENALTY},
  ]);
  const flow = {Item: {id: 'ice', quality: 'normal'}};
  await h.commands.setCost(flow, DISABLED_RESOURCE_PENALTY);
  await h.commands.setCost(water([15, 15]), DISABLED_RESOURCE_PENALTY);
  await h.commands.setCost(water([15, 100]), DISABLED_RESOURCE_PENALTY);
  assert.deepEqual(h.calls.flatMap(c => c.prices), [flow, water([15, 100])].map(flow =>
    ({resource:{flow, location:null}, penalty:1e12})));
});

test('shortcuts keep the original scope across asynchronous UI selection changes', async () => {
  const {commands, scope, host, calls} = harness();
  const send = host.send;
  host.send = async message => { await send(message); scope.target.factory = 999; };
  await commands.addFreeEnergy();
  assert.equal(scope.target.factory, 999);
  await commands.setCost('Electricity', 5);
  assert.deepEqual(calls.at(-1).prices, [{resource:{flow:'Electricity', location:null}, penalty:5}]);
});

test('failed dispatch or removed factory stops further writes', async () => {
  const h = harness();
  h.host.send = async () => { throw Error('write failed'); };
  await assert.rejects(h.commands.addFreeEnergy(), /write failed/);
  h.host.getFactory = () => null;
  await assert.rejects(h.commands.addFreeEnergy(), /不存在/);
});

test('resources require a location exactly in a universe, even when both owners share an ID', () => {
  const factory = {project:4, target:{factory:9}}, universe = {project:4, target:{universe:9}};
  const planet = {kind:'planet', name:'vulcanus'};
  const fluid = {Fluid:{name:'water', temperature:[15,100]}};
  assert.deepEqual(scopeResource(factory, fluid), {flow:fluid, location:null});
  assert.deepEqual(scopeResource(universe, fluid, planet), {flow:fluid, location:planet});
  assert.throws(() => scopeResource(universe, 'Heat'), /地点/);
  assert.throws(() => scopeResource(factory, 'Heat', planet), /地点/);
});
