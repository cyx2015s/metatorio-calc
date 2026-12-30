import { unpricedSources } from '../src/lib/mechanics/sources.ts';
import test from 'node:test';
import assert from 'node:assert/strict';
import { displayIndex, displayRates, mechanicLoads } from '../src/lib/mechanics/rates.ts';
import { indexProcesses } from '../src/lib/mechanics/processes.ts';
import { buildNetwork, networkFlowKey, networkCompatible, networkRate, networkIconQualities } from '../src/lib/mechanics/network.ts';

const item = (id, quality = 'normal') => ({Item: {id, quality}});
const fluid = (name, ...temperature) => ({Fluid: {name, temperature}});
const entry = (id, type = 'recipe', extra = {}) => ({id, enabled: true,
  mechanic: {type, ...(type === 'recipe'
    ? {recipe: {id: 'smelt', quality: 'normal'}, machine: {id: 'furnace', quality: 'normal'}}
    : type === 'mining' ? {resource: 'ore', machine: {id: 'drill', quality: 'normal'}} : {}), ...extra}});
const base = overrides => ({entries: [], index: new Map(), visibleIds: null, solutions: new Map(), solved: false,
  targets: [], externalInputs: [], implicitInputs: [], localize: (_kind, name) => name, timeScale: 'seconds',
  mergeRecipes: false, collapse: false, showUtilities: true, onlyEnabled: false, ...overrides});

test('icon quality follows the depicted prototype and preserves mixed groups', () => {
  const node = entries => ({entries});
  assert.deepEqual(networkIconQualities({flow: item('iron', 'rare'), entries: []}), ['rare']);
  assert.deepEqual(networkIconQualities({flow: fluid('water', 15, 15), entries: []}), []);
  assert.deepEqual(networkIconQualities(node([entry(1), entry(2, 'recipe', {recipe: {id: 'smelt', quality: 'rare'}}), entry(3)])), ['normal', 'rare']);
  assert.deepEqual(networkIconQualities(node([entry(1, 'mining', {resource: 'ore', machine: {id: 'drill', quality: 'legendary'}})])), []);
  assert.deepEqual(networkIconQualities(node([entry(1, 'tile-dispose', {tile: 'lava', item: {id: 'iron', quality: 'rare'}})])), ['rare']);
  for (const [type, field] of [['solar', 'machine'], ['generator', 'machine'], ['boiler', 'machine'], ['reactor', 'machine'], ['plant', 'item'], ['spoil', 'item'], ['virtual-science', 'item']]) {
    assert.deepEqual(networkIconQualities(node([entry(1, type, {[field]: {id: 'prototype', quality: 'legendary'}})])), ['legendary']);
  }
});

test('exact flow nodes preserve quality, temperature, entity and virtual science identities', () => {
  const flows = [item('iron'), item('iron', 'rare'), fluid('water', 15, 15), fluid('water', 15, 100),
    {Entity: {id: 'iron', quality: 'normal'}}, {VirtualScience: 'iron'},
    {ItemFuel: {category: ['chemical'], has_burnt_result: false}},
    {ItemFuelSupply: {category: ['chemical'], has_burnt_result: false}}];
  const graph = buildNetwork(base({entries: [entry(1)], index: new Map([[1, flows.map(flow => ({flow, amount: 1}))]])}));
  assert.equal(graph.nodes.filter(n => n.kind === 'flow').length, flows.length);
  assert.equal(new Set(flows.map(networkFlowKey)).size, flows.length);
  assert.notEqual(networkFlowKey({ItemFuel: {category: ['a', 'b']}}), networkFlowKey({ItemFuel: {category: ['b', 'a']}}));
  assert.equal(networkFlowKey({ItemFuel: {category: ['a', 'b']}}),
    networkFlowKey({ItemFuel: {has_burnt_result: false, category: ['a', 'b']}}));
});

test('temperature compatibility is directional containment, never overlap union or transitive heating', () => {
  assert.ok(networkCompatible(fluid('steam', 165, 165), fluid('steam', 100, 500)));
  assert.ok(!networkCompatible(fluid('steam', 100, 500), fluid('steam', 165, 165)));
  assert.ok(!networkCompatible(fluid('steam', 100, 200), fluid('steam', 150, 500)));
  assert.ok(!networkCompatible(fluid('steam', 100, 100), fluid('steam', 200, 200)));
  assert.ok(!networkCompatible(fluid('steam', 100, 100), fluid('water', 0, 500)));
});

test('sub-degree return flows remain separate and zero has one identity', () => {
  const cold = fluid('f', 0.125, 0.125), hot = fluid('f', 0.875, 0.875);
  const graph = buildNetwork(base({entries:[entry(1)], index:new Map([[1, [
    {flow:hot, amount:-1}, {flow:cold, amount:1},
  ]]])}));
  const grades = graph.nodes.filter(n => n.kind === 'flow').map(n => n.flow.Fluid.temperature[0]);
  assert.deepEqual(grades.sort((a,b) => a-b), [0.125, 0.875]);
  assert.ok(!networkCompatible(cold, hot));
  assert.ok(!networkCompatible(fluid('f', 0, 0), fluid('f', 0.01, 10)));
  assert.ok(networkCompatible(fluid('f', -0.25, -0.25), fluid('f', -0.25, 0)));
  assert.equal(networkFlowKey(fluid('f', -0, -0)), networkFlowKey(fluid('f', 0, 0)));
});

test('rated heat can only go down in temperature, while an explicit unrated import covers all grades', () => {
  const heat = temperature => ({HeatAt: {temperature}});
  assert.ok(networkCompatible(heat(10000), heat(5000)));
  assert.ok(networkCompatible(heat(1000), 'Heat'));
  assert.ok(!networkCompatible('Heat', heat(500)));
  assert.ok(!networkCompatible(heat(4999.99), heat(5000)));
  assert.ok(!networkCompatible(heat(5000), heat(5000)));
  assert.ok(!networkCompatible(heat(5000), {FluidHeat: {filter: ''}}));
  assert.equal(networkRate(heat(5000), 560e6, 'minutes'), '560 MW');
  const graph = buildNetwork(base({entries: [entry(1)],
    index: new Map([[1, [{flow: heat(5000), amount: -560e6}]]]),
    externalInputs: [{id: 4, flow: 'Heat', penalty: 1}, {id: 5, flow: heat(1000), penalty: 1}]}));
  assert.deepEqual(graph.nodes.filter(n => n.kind === 'external').map(n => n.external.id), [4]);
  assert.equal(graph.edges.filter(e => e.kind === 'compatibility').length, 1);
});

test('fuel compatibility keeps supply, demand, category overlap and burnt-slot restrictions', () => {
  const supply = (category, burnt = false) => ({ItemFuelSupply: {category, has_burnt_result: burnt}});
  const demand = (category, burnt = false) => ({ItemFuel: {category, has_burnt_result: burnt}});
  assert.ok(networkCompatible(supply(['a', 'b']), demand(['b', 'c'])));
  assert.ok(!networkCompatible(demand(['a']), supply(['a'])));
  assert.ok(!networkCompatible(supply(['a'], true), demand(['a'])));
  assert.ok(networkCompatible(supply(['a']), demand(['a'], true)));
  assert.ok(!networkCompatible(supply([]), demand(['a'])));
});

test('burner compatibility never merges distinct priced rows or bridges disjoint fuels', () => {
  const row = (kind, ...category) => ({[kind]: {category, has_burnt_result: false}});
  const flows = [
    row('ItemFuelSupply', 'coal'), row('ItemFuelSupply', 'wood'),
    row('ItemFuel', 'coal', 'wood'), row('ItemFuel', 'wood', 'coal'), row('ItemFuel', 'wood'),
  ];
  const graph = buildNetwork(base({
    entries: [entry(1)],
    index: new Map([[1, flows.slice(2).map(flow => ({flow, amount: -1}))]]),
    externalInputs: flows.slice(0, 2).map((flow, id) => ({id, flow, penalty: 1})),
  }));
  const ids = flows.map(flow => 'f:' + networkFlowKey(flow));
  assert.equal(graph.nodes.filter(n => n.kind === 'flow').length, 5);
  const links = graph.edges.filter(e => e.kind === 'compatibility')
    .map(e => [ids.indexOf(e.source), ids.indexOf(e.target)]).sort();
  assert.deepEqual(links, [[0, 2], [0, 3], [1, 2], [1, 3], [1, 4]]);
});

test('solved edges use actual per-mechanism amounts, including explicit zero and disabled rows', () => {
  const entries = [entry(1), entry(2), {...entry(3), enabled: false}];
  const index = new Map(entries.map(e => [e.id, [{flow: item('iron'), amount: 2}]]));
  const graph = buildNetwork(base({entries, index, solved: true, mergeRecipes: true,
    solutions: new Map([[1, {amount: 3, cost: 0}], [2, {amount: 0, cost: 0}], [3, {amount: 50, cost: 0}]])}));
  const edge = graph.edges.find(e => e.kind === 'flow');
  assert.equal(edge.label, '6/s');
  assert.deepEqual(edge.contributions.map(c => c.amount), [6, 0, 0]);
  assert.equal(graph.nodes.find(n => n.kind === 'mechanic').entries.length, 3);
});

test('unsolved merged variants list unit rates separately instead of summing alternatives', () => {
  const graph = buildNetwork(base({entries: [entry(1), entry(2)], mergeRecipes: true,
    index: new Map([[1, [{flow: item('iron'), amount: 2}]], [2, [{flow: item('iron'), amount: 4}]]])}));
  assert.equal(graph.edges[0].label, '单位 2/s / 4/s');
});

test('filter first, aggregate second; zero flow is ignored and disabled visibility is explicit', () => {
  const entries = [entry(1), entry(2), {...entry(3), enabled: false}];
  const index = new Map(entries.map(e => [e.id, [{flow: item('iron', e.id === 2 ? 'rare' : 'normal'), amount: 1}, {flow: 'Heat', amount: 0}]]));
  const graph = buildNetwork(base({entries, index, visibleIds: [2, 3], mergeRecipes: true, onlyEnabled: true}));
  assert.deepEqual(graph.nodes.find(n => n.kind === 'mechanic').entries.map(e => e.id), [2]);
  assert.ok(!graph.nodes.some(n => n.flow === 'Heat'));
});

test('collapse preserves quantities on both ends, target nodes and distinct parallel flows', () => {
  const graph = buildNetwork(base({entries: [entry(1), entry(2, 'mining')], collapse: true,
    targets: [{flow: item('goal')}], index: new Map([
      [1, [{flow: item('iron'), amount: 2}, {flow: item('copper'), amount: 4}]],
      [2, [{flow: item('iron'), amount: -3}, {flow: item('copper'), amount: -1}]],
    ])}));
  assert.equal(graph.edges.filter(e => e.kind === 'collapsed').length, 2);
  assert.ok(graph.edges.some(e => e.label.includes('产 单位 2/s → 耗 单位 3/s')));
  assert.ok(graph.nodes.some(n => n.target));
});

test('explicit and implicit sources retain identity; explicit overrides only its exact implicit flow', () => {
  const externalInputs = [{id: 7, flow: item('ore'), penalty: 5}];
  const graph = buildNetwork(base({entries: [entry(1)], index: new Map([[1,
    [{flow: item('ore'), amount: -1}, {flow: item('ore', 'rare'), amount: -1}]]]),
    externalInputs, implicitInputs: unpricedSources([{flow: item('ore')}, {flow: item('ore', 'rare')}],externalInputs)}));
  assert.equal(graph.nodes.filter(n => n.kind === 'external').length, 2);
  assert.equal(graph.nodes.filter(n => n.implicit).length, 1);
  assert.deepEqual(graph.edges.filter(e => e.kind === 'external').map(e => e.label), ['', '']);
});

test('utility visibility hides utility sources and links, without hiding mechanism nodes', () => {
  const graph = buildNetwork(base({entries: [entry(1)], showUtilities: false,
    index: new Map([[1, [{flow: 'Electricity', amount: -100}, {flow: item('iron'), amount: 1}]]]), implicitInputs: [{flow: 'Electricity'}]}));
  assert.equal(graph.nodes.length, 2);
  assert.ok(graph.nodes.every(n => !n.utility));
  assert.equal(networkRate('Electricity', 24000, 'minutes'), '24 kW');
  assert.equal(networkRate(item('iron'), 2, 'minutes'), '120/min');
});

test('power and heat goals remain visible main-chain nodes when optional utilities are hidden', () => {
  for (const goal of ['Electricity', 'Heat']) {
    const graph = buildNetwork(base({entries: [entry(1)], showUtilities: false, targets: [{flow: goal}],
      index: new Map([[1, [{flow: goal, amount: 1000}]]])}));
    assert.ok(graph.nodes.some(node => node.flow === goal && node.target && !node.utility));
    assert.equal(graph.edges.length, 1);
    assert.equal(graph.edges[0].utility, false);
  }
});

test('1000 mechanisms remain sparse and retain their original identities', () => {
  const entries = Array.from({length: 1000}, (_, i) => entry(i + 1, 'mining'));
  const index = new Map(entries.map(e => [e.id, [{flow: item('ore'), amount: 1}]]));
  const graph = buildNetwork(base({entries, index, mergeRecipes: true}));
  assert.equal(graph.nodes.length, 1001);
  assert.equal(graph.edges.length, 1000);
  const distinct = buildNetwork(base({entries, index: new Map(entries.map(e =>
    [e.id, [{flow: item(`ore-${e.id}`), amount: 1}]])), mergeRecipes: true}));
  assert.equal(distinct.nodes.length, 2000);
  assert.equal(distinct.edges.length, 1000);
});

const pollution = (name = 'pollution') => ({Pollution: {name}});
const burn = (source, ...emission_delta) => ({source, watts: 15000, emission_delta});

test('receipts are totals, applied once before grouping and time conversion, with no preview mutation', () => {
  const entries = [entry(1), entry(2)];
  const raw = Object.freeze([Object.freeze({flow: pollution(), amount: 0.2}), {flow: item('soil'), amount: -20}]);
  const previews = new Map([[1, raw], [2, raw]]);
  // Two machines draw 15 kW each from distinct 3.5x fuels. The other
  // variant is half loaded and draws only neutral fuel.
  const solutions = mechanicLoads([
    {mechanic: 1, amount: 2, cost: 9, fuel_draws: [burn(11, ['pollution', 0.1]), burn(12, ['pollution', 0.1])]},
    {mechanic: 2, amount: 0.5, cost: 9, fuel_draws: []},
  ]);
  const index = displayIndex(previews, entries, solutions);
  assert.equal(networkRate(pollution(), displayRates(raw, entries[0], solutions.get(1))[0].amount * 2, 'minutes'), '36/min');
  assert.strictEqual(index.get(2), raw);
  assert.strictEqual(previews.get(1), raw);
  const graph = buildNetwork(base({entries, index, solutions, solved: true, mergeRecipes: true, timeScale: 'minutes'}));
  const edge = graph.edges.find(e => e.flow.Pollution);
  assert.equal(edge.label, '42/min');
  assert.deepEqual(edge.contributions.map(c => networkRate(edge.flow, c.amount, 'seconds')), ['0.6/s', '0.1/s']);
  assert.equal(graph.edges.find(e => e.flow.Item).label, '3000/min');

  for (const none of [undefined, null, {amount: 0, fuel_draws: [burn(1, ['pollution', 1])]},
      {amount: 2}, {amount: 2, fuel_draws: []}, {amount: 2, fuel_draws: [{source: 1, watts: 1}]}]) {
    assert.strictEqual(displayRates(raw, entries[0], none), raw);
  }
  assert.strictEqual(displayIndex(previews, entries), previews);
  assert.strictEqual(displayRates(raw, {...entries[0], enabled: false}, solutions.get(1)), raw);
  assert.equal(raw[0].amount, 0.2);
});

test('fuel adjustments follow the consuming site, allow a missing nominal species, cancellation and a sign change', () => {
  const a = {kind: 'planet', name: 'nauvis'}, b = {kind: 'planet', name: 'gleba'};
  const entries = [{...entry(1), location: a}, {...entry(2), location: b}];
  const previews = new Map([
    [1, [{location: a, flow: pollution(), amount: 0.2}, {location: a, flow: pollution('dust'), amount: 0.1}]],
    [2, [{location: b, flow: pollution(), amount: 0.2}]],
  ]);
  const solutions = mechanicLoads([
    {mechanic: 1, location: a, amount: 3, fuel_draws: [
      burn(11, ['pollution', -0.6], ['spores', 0.12], ['dust', -0.6], ['fumes', -0.04]),
      burn(12, ['spores', 0.03], ['fumes', 0.04]),
    ]},
    {mechanic: 2, location: b, amount: 1, fuel_draws: [burn(13, ['pollution', 0.5])]},
  ]);
  const index = displayIndex(previews, entries, solutions);
  assert.deepEqual(index.get(1).map(r => [r.location, r.flow.Pollution.name, Math.sign(r.amount)]), [[a,'dust',-1], [a,'spores',1]]);
  const model = opts => buildNetwork(base({entries, index, solutions, solved: true, mergeRecipes: true, ...opts}));
  const graph = model({});
  const rates = graph.edges.map(e => [e.flow.Pollution.name, e.label, graph.nodes.find(n => n.id === e.source).kind]);
  assert.deepEqual(rates, [['dust', '0.3/s', 'flow'], ['spores', '0.15/s', 'mechanic'], ['pollution', '0.7/s', 'mechanic']]);
  assert.equal(model({showUtilities: false}).edges.length, 0);
  assert.deepEqual(model({locationFilter: b}).edges.map(e => e.label), ['0.7/s']);
  assert.equal(model({locationFilter: a}).edges.length, 2);
  const unit = buildNetwork(base({entries, index: previews, locationFilter: a, solved: false}));
  assert.deepEqual(unit.edges.map(e => e.label), ['单位 0.2/s', '单位 0.1/s']);
});

test('scripted modes on the same device stay distinct when merging recipes', () => {
  const entries = ['quiet', 'fast'].map((id,i) => ({
    id:i+1, enabled:true, mechanic:{type:'process', machine:{id:'screen', quality:'rare'},
      process:{provider:'wet', id, revision:1}},
  }));
  const {nodes} = buildNetwork(base({entries, mergeRecipes:true}));
  assert.equal(nodes.length, 2);
  for (const node of nodes) {
    assert.equal(node.entries.length, 1);
    assert.match(node.label, new RegExp('wet/' + node.entries[0].mechanic.process.id + '@1'));
    assert.deepEqual(networkIconQualities(node), ['rare']);
  }
  const localize = (kind,id) => ({'tile/sea':'海面','quality/rare':'稀有','entity/screen':'筛网'}[kind+'/'+id] ?? id);
  const processes = indexProcesses(entries.map(({mechanic},i) => ({
    process:mechanic.process, machine:mechanic.machine, title:i ? '过滤':'沉淀', tile:i ? null:'sea',
  })),localize);
  const named = buildNetwork(base({entries, processes, localize, mergeRecipes:true}));
  assert.equal(named.nodes.length, 2);
  assert.match(named.nodes[0].label, /沉淀 · 海面/);
  assert.match(named.nodes[1].label, /过滤/);
  for (const node of named.nodes) {
    assert.match(node.label, /稀有\n筛网/);
    assert.match(node.search, /筛网/);
    assert.ok(node.search.includes(node.entries[0].mechanic.process.id));
  }
  const identical = indexProcesses(entries.map(({mechanic}) => ({
    process:mechanic.process, machine:mechanic.machine, title:'过滤', tile:'sea',
  })), localize);
  const graph = buildNetwork(base({entries, processes:identical, localize, mergeRecipes:true}));
  assert.deepEqual(graph.nodes.map(node => node.label.split('\n')[0]), ['过滤 · 海面 · quiet', '过滤 · 海面 · fast']);
});
