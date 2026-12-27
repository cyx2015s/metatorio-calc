import test from 'node:test';
import assert from 'node:assert/strict';
import { tableMessage } from '../src/lib/runtime/table-message.ts';
import { createExternalInputShortcuts, DISABLED_RESOURCE_PENALTY, displayedCost, internalCost, sourceKey } from '../src/lib/external-input-shortcuts.ts';

const free = [{flow: 'Electricity', penalty: 0}, {flow: 'Heat', penalty: 0}];

function harness(inputs = []) {
  const factory = {external_inputs: structuredClone(inputs)}, calls = [];
  const host = {
    getFactory: scope => scope.project === 1 && scope.factory === 2 ? factory : null,
    async send(message) {
      calls.push(message);
      const {prices} = message.action.action.table['external-input']['set-prices'];
      for (const price of prices) {
        const old = factory.external_inputs.find(input => sourceKey(input.flow) === sourceKey(price.flow));
        if (old) old.penalty = price.penalty;
        else factory.external_inputs.push({...price, id: factory.external_inputs.length + 10});
      }
    },
  };
  return {factory, calls, host, commands: createExternalInputShortcuts(host, {project: 1, factory: 2})};
}

test('free energy adds exact zero-cost power and heat once', async () => {
  const h = harness();
  await h.commands.addFreeEnergy();
  await h.commands.addFreeEnergy();
  assert.deepEqual(h.factory.external_inputs.map(({flow, penalty}) => ({flow, penalty})), free);
  assert.equal(h.calls.length, 1);
  assert.equal(h.commands.hasFreeEnergy(), true);
});

test('free energy reuses existing entries and updates their costs without duplicates', async () => {
  const h = harness([{id: 3, flow: 'Electricity', penalty: 7}, {id: 4, flow: 'Heat', penalty: 0}]);
  await h.commands.addFreeEnergy();
  assert.deepEqual(h.calls[0].action.action, {table: {'external-input': {'set-prices': {prices: free}}}});
  assert.equal(h.calls.length, 1);
  assert.deepEqual(h.factory.external_inputs, [{id: 3, flow: 'Electricity', penalty: 0}, {id: 4, flow: 'Heat', penalty: 0}]);
});

test('unrestricted heat is one external source, heat grades and ordered fuel categories stay distinct', async () => {
  const hot = {id: 5, flow: {HeatAt: {temperature: 500}}, penalty: 7};
  const h = harness([{id: 3, flow: 'Electricity', penalty: 0}, {id: 4, flow: 'HeatSupply', penalty: 9}, hot]);
  await h.commands.addFreeEnergy();
  assert.equal(h.commands.hasFreeEnergy(), true);
  assert.deepEqual(h.factory.external_inputs, [{id: 3, flow: 'Electricity', penalty: 0}, {id: 4, flow: 'HeatSupply', penalty: 0}, hot]);
  const fuel = (category, has_burnt_result = true) => sourceKey({ItemFuel: {category, has_burnt_result}});
  assert.notEqual(fuel(['a', 'b']), fuel(['b', 'a']));
  assert.notEqual(fuel(['a', 'b']), fuel(['a', 'b'], false));
});

test('a universe price change is atomic, guarded and bound to exactly one location', async () => {
  const location = {kind: 'planet', name: 'nauvis'}, elsewhere = {kind: 'space'};
  const h = harness(free.map((input, id) => ({...input, location: elsewhere, id})));
  const scope = {project: 1, factory: 2, kind: 'universe'};
  const commands = createExternalInputShortcuts(h.host, scope);
  const guard = {project: 1, revision: 9, session: 'test', context_generation: 1};
  h.host.send = async (message, expected) => { h.calls.push(message); assert.equal(expected, guard); };
  assert.equal(commands.hasFreeEnergy(elsewhere), true);
  assert.equal(commands.hasFreeEnergy(location), false);
  await assert.rejects(commands.addFreeEnergy(), /地点/);
  await commands.addFreeEnergy(location, guard);
  assert.deepEqual(h.calls, [{scope: 'universe', action: {project: 1, universe: 2, action: {table: {
    'external-input': {'set-prices': {prices: free.map(({flow, penalty}) => ({flow: {location, flow}, penalty}))}},
  }}}}]);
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
  const h = harness([{id: 3, flow: {Item: {id: 'ice', quality: 'rare'}}, penalty: 0}]);
  const flow = {Item: {id: 'ice', quality: 'normal'}};
  await h.commands.setCost(flow, DISABLED_RESOURCE_PENALTY);
  await h.commands.setCost(flow, DISABLED_RESOURCE_PENALTY);
  assert.equal(h.calls.length, 1);
  assert.deepEqual(h.calls[0].action.action.table['external-input']['set-prices'].prices, [{flow, penalty: 1e12}]);
  assert.equal(h.factory.external_inputs[0].penalty, 0);
  assert.ok(Number.isFinite(DISABLED_RESOURCE_PENALTY));
  await h.commands.setCost({Fluid: {name: 'water', temperature: [15, 15]}}, DISABLED_RESOURCE_PENALTY);
  await h.commands.setCost({Fluid: {name: 'water', temperature: [15, 100]}}, DISABLED_RESOURCE_PENALTY);
  assert.equal(h.factory.external_inputs.filter(input => input.flow?.Fluid).length, 2);
});

test('shortcuts keep the original scope across asynchronous UI selection changes', async () => {
  const h = harness(), scope = {project: 1, factory: 2};
  const commands = createExternalInputShortcuts(h.host, scope);
  const send = h.host.send;
  h.host.send = async message => { await send(message); scope.factory = 999; };
  await commands.addFreeEnergy();
  assert.equal(scope.factory, 999);
  assert.ok(h.calls.every(call => call.action.project === 1 && call.action.factory === 2));
});

test('failed dispatch or removed factory stops further writes', async () => {
  const h = harness();
  h.host.send = async () => { throw Error('write failed'); };
  await assert.rejects(h.commands.addFreeEnergy(), /write failed/);
  h.host.getFactory = () => null;
  await assert.rejects(h.commands.addFreeEnergy(), /不存在/);
});

test('flow commands encode every supplied location exactly once and preserve scalar edits', () => {
  const planet = {kind:'planet', name:'vulcanus'}, space = {kind:'space'};
  const fluid = {Fluid:{name:'water', temperature:[15,100]}};
  const add = at => ({'target-expression':{add:{constant:0, terms:[
    {flow:at(fluid, planet), coefficient:-1}, {flow:at('Heat', space), coefficient:2},
  ]}}});
  for (const kind of ['factory','universe']) {
    const scope = {project:4, factory:9, ...(kind === 'universe' ? {kind} : {})};
    const expected = (flow, location) => kind === 'factory' ? flow : {location, flow};
    assert.deepEqual(tableMessage(scope, add), {
      scope:kind, action:{project:4, [kind]:9, action:{table:add(expected)}},
    });
    const amount = {target:{'set-amount':{target:42,amount:0}}};
    assert.deepEqual(tableMessage(scope, amount), {
      scope:kind, action:{project:4, [kind]:9, action:{table:amount}},
    });
  }
  assert.throws(() => tableMessage({project:4,factory:9,kind:'universe'}, at => ({
    'external-input':{add:{flow:at('Heat'),penalty:0}},
  })), /地点/);
});
