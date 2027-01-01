import {routes} from './route-fixture.cjs';
import { unpricedSources } from '../src/lib/mechanics/sources.ts';
import test from 'node:test';
import assert from 'node:assert/strict';
import { displayIndex, displayRates, mechanicLoads } from '../src/lib/mechanics/rates.ts';
import { indexProcesses } from '../src/lib/mechanics/processes.ts';
import { exactFlowKey } from '../src/lib/flow-key.ts';
import { rateMagnitude } from '../src/lib/flow-rate.ts';
import { buildNetwork, networkFlowTarget, networkIconQualities } from '../src/lib/mechanics/network.ts';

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

test('exact flow nodes preserve grade, temperature, prototype kind and resource contract', () => {
  const target = {Resource: {namespace: '海岸/测量', revision: 2, id: 'iron'}};
  const flows = [item('iron'), item('iron', 'rare'), fluid('water', 15, 15), fluid('water', 15, 100),
    {Entity: {id: 'iron', quality: 'normal'}}, {VirtualScience: 'iron'},
    {Resource: {id: 'iron', namespace: '海岸/测量', revision: 2}},
    {Resource: {...target.Resource, revision: 1}}, {Resource: {...target.Resource, namespace: '内陆/测量'}},
    {ItemFuel: {category: ['chemical'], has_burnt_result: false}},
    {ItemFuelSupply: {category: ['chemical'], has_burnt_result: false}}];
  const graph = buildNetwork(base({entries: [entry(1)], targets: [{flow: target}],
    index: new Map([[1, flows.map(flow => ({flow, amount: 1}))]])}));
  assert.equal(graph.nodes.filter(n => n.kind === 'flow').length, flows.length);
  assert.deepEqual(graph.nodes.filter(n => n.target).map(n => n.flow), [target]);
  assert.equal(new Set(flows.map(exactFlowKey)).size, flows.length);
  assert.equal(exactFlowKey({ItemFuel: {category: ['a', 'b']}}), exactFlowKey({ItemFuel: {category: ['b', 'a']}}));
  assert.equal(exactFlowKey({ItemFuel: {category: ['a', 'b']}}),
    exactFlowKey({ItemFuel: {has_burnt_result: false, category: ['a', 'b']}}));
});

// Observe physical reachability, independent of the layout and node ids.
function path(model, source, target) {
  const visited = new Set([source.id]);
  for (const id of visited) {
    for (const e of model.edges) if (e.source === id) visited.add(e.target);
  }
  return visited.has(target.id);
}
const resource = (flow, location=null) => ({flow,location});
const order = (flow, amount, location) => ({resource:resource(flow,location),role:'order',amount});
const byEntry = (model,id) => model.nodes.find(n => n.entries.some(e=>e.id===id));

test('negative steam orders cool without a machine and only the delivered heat reaches its target', () => {
  const hot = fluid('bio:steam',500,500), cold=fluid('bio:steam',165,165);
  const named = {FluidHeat:{filter:'bio:steam'}}, heat = {FluidHeat:{filter:''}};
  const report = {transfers:[
    {from:resource(hot),to:resource(cold),amount:1,heat:[resource(named),67_000]},
    {from:resource(named),to:resource(heat),amount:67_000},
  ],boundary:[order(hot,-1), order(cold,1), order(heat,67_000)]};
  const build = extra => buildNetwork(base({solved:true,showUtilities:false,report,...extra}));
  const model = build();
  const terminal = model.nodes.find(n => n.kind==='external');
  const outlet = f => model.nodes.find(n => n.target && n.flow===f);
  assert.ok(path(model,terminal,outlet(cold)));
  assert.ok(path(model,terminal,outlet(heat)));
  assert.ok(!path(model,outlet(cold),outlet(heat)));
  const release = model.nodes.find(n => n.kind==='transfer');
  assert.deepEqual(model.edges.filter(e=>e.target===release.id).map(e=>e.label), ['1/s']);
  assert.deepEqual(model.edges.filter(e=>e.source===release.id).map(e=>e.label).sort(), ['1/s','67 kW']);
  assert.equal(build({visibleIds:[]}).nodes.length, 0);
  const preview = build({solved:false,targets:[resource(cold),resource(hot)]});
  assert.equal(preview.edges.length,0);
});

test('two cooling allocations into the same interval keep distinct heat yields and a single debit each', () => {
  const hot = fluid('f',0.9,0.9), cold = fluid('f',0.2,0.3), heat = {FluidHeat:{filter:'f'}};
  const report = {transfers:[{from:resource(hot),to:resource(cold),amount:0.53,heat:[resource(heat),318]},
    {from:resource(hot),to:resource(cold),amount:0.47,heat:[resource(heat),329]}],
    boundary:[order(hot,-1), order(cold,1), order(heat,647)]};
  const model = buildNetwork(base({solved:true,report}));
  const releases = model.nodes.filter(n=>n.kind==='transfer');
  assert.equal(releases.length,2);
  const debits = releases.flatMap(r=>model.edges.filter(e=>e.target===r.id).map(e=>e.label));
  assert.deepEqual(debits.sort(),['0.47/s','0.53/s']);
  assert.deepEqual(model.edges.filter(e=>e.flow===heat).map(e=>e.label).sort(),['318 W','329 W']);
});

test('sub-degree return flows remain separate and zero has one identity', () => {
  const cold = fluid('f', 0.125, 0.125), hot = fluid('f', 0.875, 0.875);
  const graph = buildNetwork(base({entries:[entry(1)], index:new Map([[1, [
    {flow:hot, amount:-1}, {flow:cold, amount:1},
  ]]])}));
  const grades = graph.nodes.filter(n => n.kind === 'flow').map(n => n.flow.Fluid.temperature[0]);
  assert.deepEqual(grades.sort((a,b) => a-b), [0.125, 0.875]);
  assert.equal(exactFlowKey(fluid('f', -0, -0)), exactFlowKey(fluid('f', 0, 0)));
});

test('only the unrestricted heat actually billed can reach this graded heater', () => {
  const heat = temperature => ({HeatAt: {temperature}});
  const inputs = [{id:4,flow:'Heat',penalty:1},{id:5,flow:heat(1000),penalty:1}];
  const index = new Map([[1,[{flow:heat(5000),amount:-560e6}]]]);
  const report = {supplies:[{resource:resource('Heat'),amount:560e6,cost:560e6}],
    transfers:[{from:resource('HeatSupply'),to:resource(heat(5000)),amount:560e6}]};
  const graph = buildNetwork(base({entries:[entry(1)], index, timeScale:'minutes',
    externalInputs:inputs, solved:true,solutions:new Map([[1,{amount:1}]]),report}));
  const sources = graph.nodes.filter(n => n.kind==='external');
  assert.deepEqual(sources.map(n=>n.external.id), [4]);
  assert.ok(path(graph,sources[0],byEntry(graph,1)));
  assert.equal(graph.edges.length,3);
  assert.ok(graph.edges.every(edge=>edge.label==='560 MW'));
});

test('metered groups cannot leak across ordered burner ports or a quoted but idle source', () => {
  const supply = {ItemFuelSupply:{category:['coal'],has_burnt_result:true}};
  const demand = {ItemFuel:{category:['coal','wood'],has_burnt_result:true}};
  const entries = [entry(1),entry(2),entry(3),entry(4)];
  const index = new Map(entries.map(({id})=>[id,[{flow:id<3?supply:demand,amount:id<3?75_000:-75_000}]]));
  const solutions = mechanicLoads(entries.map(({id})=>({mechanic:id,amount:1,
    channels:[[resource(id<3?supply:demand),{fuel:id}]]})));
  const transfers = [1,2].map(id=>({from:resource(supply), to:resource(demand), from_channel:{fuel:id}, to_channel:{fuel:id+2},amount:75_000}));
  const build = visibleIds => buildNetwork(base({entries,index,solved:true,solutions,visibleIds,mergeRecipes:true,
    report:{transfers},externalInputs:[{flow:supply,penalty:1,id:99}]}));
  const all = build(null);
  assert.equal(all.nodes.filter(n=>n.kind==='external').length,0);
  for (const source of [1,2]) for (const sink of [3,4]) {
    assert.equal(path(all,byEntry(all,source),byEntry(all,sink)),sink===source+2);
  }
  const focus = (model, row) => networkFlowTarget(model, resource(demand), row);
  assert.equal(focus(all), undefined, 'a total cannot single out either private fuel group');
  const selected = all.nodes.find(n => n.id === focus(all, 4));
  assert.ok(path(all, selected, byEntry(all, 4)));
  assert.ok(!path(all, selected, byEntry(all, 3)));
  const partial = build([1]);
  assert.equal(focus(partial, 4), undefined, 'the visible channel must not impersonate a hidden neighbor');
  assert.deepEqual(partial.nodes.filter(n=>n.kind==='flow').map(n=>n.channel.fuel).sort(),[1,3]);
  assert.equal(partial.edges.filter(e=>e.kind==='transfer').length,1);
  assert.deepEqual(build([]).nodes,[]);
});

test('a spent small rocket cannot start a heavy shipment even at the same port', () => {
  const lift = 'RocketWeightCapacity';
  const entries = [entry(7),entry(8),entry(9,'process',{process:routes[0].process,item:item('pod').Item,peer:{kind:'space'}})];
  const channels = [{batch:500},{batch:2000},{freight:2000}];
  const solutions = mechanicLoads(entries.map(({id},i)=>({mechanic:id,amount:1,channels:[[resource(lift),channels[i]]]})));
  const index = new Map(entries.map(({id},i)=>[id,[{flow:lift,amount:[500,2000,-2000][i]}]]));
  const transfers = [{from:resource(lift),to:resource(lift),from_channel:channels[0],to_channel:'outlet',amount:500},
    {from:resource(lift),to:resource(lift),from_channel:channels[1],to_channel:channels[2],amount:2000}];
  const model = buildNetwork(base({entries,index,solutions,solved:true,report:{transfers,boundary:[order(lift,500)]}}));
  const loaded = byEntry(model,9), small = byEntry(model,7);
  assert.ok(path(model,byEntry(model,8),loaded));
  assert.ok(!path(model,small,loaded));
  const deliveries = model.nodes.filter(n=>n.target);
  assert.equal(deliveries.length,1);
  assert.ok(path(model,small,deliveries[0]));
  assert.ok(!path(model,loaded,deliveries[0]));
  assert.equal(networkFlowTarget(model, resource(lift)), deliveries[0].id);
  for (const nodes of [model.nodes, [...model.nodes].reverse()]) {
    const focus = networkFlowTarget({...model, nodes}, resource(lift), 9);
    const selected = nodes.find(n => n.id === focus);
    assert.ok(path(model, selected, loaded));
    assert.ok(!path(model, small, selected));
  }
});

test('trade-only orders, idle permissions and open draws retain distinct external rates', () => {
  const ore=item('ore'), copper=item('copper'), sand=item('sand');
  const report={boundary:[order(ore,3),order(copper,0),
    {resource:resource(sand),role:'open_input',amount:-1},
    {resource:resource(item('idle')),role:'open_input',amount:0}],
    supplies:[{resource:resource(ore),amount:3,cost:6}]};
  const graph=buildNetwork(base({report,solved:true,externalInputs:[{id:13,flow:ore,penalty:2},{id:14,flow:copper,penalty:3}]}));
  assert.deepEqual(graph.nodes.filter(n=>n.target).map(n=>n.flow.Item.id).sort(),['copper','ore']);
  assert.deepEqual(graph.edges.map(e=>e.label).sort(),['1/s','3/s']);
  assert.deepEqual(graph.nodes.filter(n=>n.kind==='external').map(n=>n.flow.Item.id).sort(),['ore','sand']);
  assert.notEqual(rateMagnitude(ore, 1e-20, 'seconds'),rateMagnitude(ore,0,'seconds'));
});

test('solved edges use actual per-mechanism amounts, including explicit zero and disabled rows', () => {
  const entries = [entry(1), entry(2), {...entry(3), enabled: false}];
  const index = new Map(entries.map(e => [e.id, [{flow: item('iron'), amount: 2}]]));
  const graph = buildNetwork(base({entries, index, solved: true, mergeRecipes: true,
    solutions: new Map([[1, {amount: 3, cost: 0}], [2, {amount: 0, cost: 0}], [3, {amount: 50, cost: 0}]])}));
  const edge = graph.edges.find(e => e.kind === 'flow');
  assert.equal(edge.label, '6/s');
  assert.deepEqual(edge.contributions.map(c => c.amount), [6]);
  const split = buildNetwork(base({entries,index,solved:true,solutions:new Map([[1,{amount:3}],[2,{amount:0}],[3,{amount:50}]])}));
  assert.equal(split.edges.length,1);
  assert.ok(byEntry(split,2).unused && byEntry(split,3).disabled);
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

test('a collapsed view retains the surplus between an active producer and consumer', () => {
  const ore = item('ore');
  const entries = [entry(1), entry(2, 'mining')];
  const graph = buildNetwork(base({entries, solved:true, collapse:true,
    solutions:mechanicLoads([{mechanic:1,amount:1}, {mechanic:2,amount:1}]),
    report:{boundary:[{resource:resource(ore),role:'surplus',amount:1}]},
    index:new Map([[1,[{flow:ore,amount:3}]], [2,[{flow:ore,amount:-2}]]]),
  }));
  const port = graph.nodes.find(n => n.id === networkFlowTarget(graph, resource(ore)));
  assert.ok(path(graph, byEntry(graph,1), port) && path(graph, port, byEntry(graph,2)));
  assert.match(port.detail, /1\/s/);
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
  assert.equal(rateMagnitude('Electricity', 24000, 'minutes'), '24 kW');
  assert.equal(rateMagnitude(item('iron'), 2, 'minutes'), '120/min');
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
const drawAt = (location, source, ...rates) => ({
  source, watts: 15000,
  emission_delta: rates.map(([name, amount]) => ({resource: resource(pollution(name), location), amount})),
});
const burn = (...args) => drawAt(null, ...args);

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
  assert.equal(rateMagnitude(pollution(), displayRates(raw, entries[0], solutions.get(1))[0].amount * 2, 'minutes'), '36/min');
  assert.strictEqual(index.get(2), raw);
  assert.strictEqual(previews.get(1), raw);
  const graph = buildNetwork(base({entries, index, solutions, solved: true, mergeRecipes: true, timeScale: 'minutes'}));
  const edge = graph.edges.find(e => e.flow.Pollution);
  assert.equal(edge.label, '42/min');
  assert.deepEqual(edge.contributions.map(c => rateMagnitude(edge.flow, c.amount, 'seconds')), ['0.6/s', '0.1/s']);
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
      drawAt(a, 11, ['pollution', -0.6], ['spores', 0.12], ['dust', -0.6], ['fumes', -0.04]),
      drawAt(a, 12, ['spores', 0.03], ['fumes', 0.04]),
    ]},
    {mechanic: 2, location: b, amount: 1, fuel_draws: [drawAt(b, 13, ['pollution', 0.5])]},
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

test('a remote metered port leaves the same flow at the machine and on a separate account alone', () => {
  const home = {kind: 'planet', name: 'nauvis'}, remote = {kind: 'planet', name: 'gleba'};
  const dimensions = [{axis: {namespace: 'transport', id: 'contract', revision: 1}, member: 'west'}];
  const at = (location, extra = {}) => ({flow: pollution(), location, amount: 1, ...extra});
  const preview = [at(home), at(remote, {dimensions}), at(remote)];
  const load = {mechanic: 1, location: home, amount: 2, fuel_draws: [drawAt(remote, 3, ['pollution', -2])]};
  const rows = displayRates(preview, {...entry(1), location: home}, load);
  assert.deepEqual(rows, preview.slice(0, 2));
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
