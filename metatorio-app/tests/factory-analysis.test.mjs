import test from 'node:test';
import assert from 'node:assert/strict';
import {
  bestRows, chartAxis, differences, fmt, markerOffsets, metricChoice, metricLabel, percent,
  recipeGroup, resourceLabel, termLabel, usageLabel, validateBudget,
} from '../src/lib/ui/analysis/analysis.ts';
import { indexProcesses } from '../src/lib/mechanics/processes.ts';

test('analysis identifies installed process modes by role and retains unavailable keys across scopes', () => {
  const process = {provider:'sample',id:'alt',revision:3};
  const machine = {id:'device',quality:'rare'};
  const mechanic = {type:'process', process, machine};
  const name = (kind,id) => ({'entity/device':'设备','tile/ocean':'海面','quality/rare':'稀有'}[kind+'/'+id] ?? id);
  const options = indexProcesses([{process,machine,title:'潮汐',tile:'ocean'}],name);
  const local = {column:{mechanic}};
  const placed = {column:{location:{kind:'planet',name:'nauvis'},mechanic}};
  assert.equal(usageLabel(local,name,options),'潮汐 · 海面 · 设备 · 稀有');
  assert.equal(usageLabel(placed,name,options),'nauvis · 潮汐 · 海面 · 设备 · 稀有');
  assert.match(usageLabel(placed,name,indexProcesses([],name)),/不可用.*sample\/alt@3/);
  // The budget and the selected activity refer to the same installed point,
  // including its site and quality, even though the term has no machine copy.
  const term = { location:placed.column.location, factor:2, measure:{mode:process} };
  assert.ok(termLabel(term,name,options).includes(usageLabel(placed,name,options)));
  const next = indexProcesses([{process:{...process,revision:4},machine,title:'新版本'}],name);
  assert.equal(termLabel(term,name,next), termLabel(term,name,indexProcesses([],name)));
  assert.notEqual(termLabel(term,name,next), termLabel(term,name,options));
});

const row = (id, status, loss, amount = 0) => ({
  location: null, recipe: {id: 'plate', quality: 'normal'},
  id, status, loss, amount, reduced_cost: loss === null ? 40 : loss * 10,
});

test('linear metrics show weights, physical scope, quality and rate units', () => {
  const name = (_kind, id) => id;
  const text = measure => termLabel({ location: {kind:'planet',name:'vulcanus'}, factor: -0.123456789, measure }, name);
  const land = {id:'demo:small', label:'用地', unit:'格'};
  assert.equal(metricLabel({linear: land}, name), '用地 · 格 · demo:small');
  assert.notEqual(metricLabel({linear: {...land,id:'demo:large'}}, name), metricLabel({linear:land},name));
  assert.match(text({machine:{ id: 'furnace', quality:'rare' }}), /-0.123456789.*vulcanus.*设备台数.*furnace.*rare/);
  assert.match(text({recipe:{ id: 'iron', quality:'normal' }}), /配方运行台数.*iron/);
  assert.match(text({supply:'Electricity'}), /外供.*MW/);
  assert.match(text({'net-input':'Heat'}), /逐机制净消耗.*MW/);
  assert.match(text({'net-output':{Item:{ id:'gear', quality:'normal' }}}), /逐机制净产出.*gear.*\/s/);
});

test('compare configurations only within a location, recipe and quality', () => {
  const variants = [
    row(10, 'unpriced', null), row(11, 'loss', 0.2), row(12, 'loss', 0.3),
    {...row(13, 'loss', 0.1), location: 'space'},
    {...row(14, 'unpriced', null), recipe: {id: 'plate', quality: 'rare'}},
    {...row(15, 'loss', 0.1), recipe: {id: 'plate-alt', quality: 'normal'}},
  ];
  assert.equal(recipeGroup(variants[0]), recipeGroup(variants[1]));
  assert.deepEqual(bestRows(variants).map(r => r.id), [11, 13, 14, 15]);
  assert.equal(bestRows([...variants, row(16, 'marginal', 0)])[0].id, 16);
  assert.equal(bestRows([...variants, row(20, 'used', 0, 4), row(21, 'used', 0, 8), row(16, 'marginal', 0)])[0].id, 21);
});

test('budget inputs accept zero and reject empty, nonfinite, inverted or self-penalising limits', () => {
  const base = {metric: 'power', min: null, max: 0, penalty: null};
  assert.equal(validateBudget(base), undefined);
  assert.equal(validateBudget({...base, min: -2, penalty: 3}), undefined);
  for (const patch of [{min: 1}, {max: null}, {max: NaN}, {min: -Infinity}, {penalty: 0},
    {penalty: Infinity}, {metric: 'cost', penalty: 3}]) {
    assert.ok(validateBudget({...base, ...patch}));
  }
});

test('changes include removed and newly used equipment in descending absolute order', () => {
  const before = [{id: 1, n: 5}, {id: 3, n: 3}];
  const after = [{id: 2, n: 10}, {id: 3, n: 2}];
  const rows = differences(before, after, v => v.id, v => v.n);
  assert.deepEqual(rows.map(r => [r.entry.id, r.from, r.to, r.delta]),
    [[2,0,10,10], [1,5,0,-5], [3,3,2,-1]]);
});

test('single optimum and close vertices keep exact coordinates with separate controls', () => {
  assert.equal(chartAxis([3]).position(3), 50);
  const axis = chartAxis([-5, 2, 3, 5]);
  assert.equal(axis.position(3), 80);
  const points = [{x: 0, y: 100}, {x: 81, y: 11}, {x: 81.5, y: 10.9}, {x: 100, y: 0}];
  const before = structuredClone(points);
  const offsets = markerOffsets(points, 450, 195);
  assert.deepEqual(points, before);
  assert.equal(offsets[0].dx, 0);
  assert.ok(Math.abs(offsets[1].dx - offsets[2].dx) >= 25);
});

test('explicit units distinguish energy supply from raw flow and unpriced from zero', () => {
  const name = (_kind, id) => id;
  const supply = {location: null, flow: 'Electricity'};
  assert.match(metricLabel({supply}, name), /MW/);
  assert.match(metricLabel({supply: {location: null, flow: {Item: {id: 'ore', quality: 'normal'}}}}, name), /ore.*\/s/);
  assert.ok(resourceLabel(supply, name));
  const inlet = {location:{kind:'planet',name:'nauvis'},flow:'HeatSupply'};
  const choice = metricChoice({supply:inlet});
  assert.deepEqual(choice, {supply:{location:inlet.location,flow:'Heat'}});
  assert.equal(metricLabel({supply:inlet},name),metricLabel(choice,name));
  const inherited = {supply:{...inlet, location:null}};
  assert.equal(metricLabel(inherited,name,inlet.location),metricLabel(choice,name));
  assert.equal(metricChoice(inherited).supply.location,null);
  assert.notEqual(metricLabel({supply:{...inlet,location:{kind:'space'}}},name),metricLabel(choice,name));
  assert.notEqual(resourceLabel(inlet,name),resourceLabel(choice.supply,name), 'balance labels keep the two heat ports distinct');
  assert.equal(percent(null), '—');
  assert.equal(percent(0), '0.00%');
  assert.equal(percent(1e-6), '<0.01%');
  assert.equal(fmt(-0), '0');
  assert.equal(fmt(NaN), '—');
});

test('additional candidates distinguish negative reduced cost and missing prices', () => {
  const unknown={...row(1,'missing-price',null),reduced_cost:null};
  const beneficial=row(2,'opportunity',-0.3);
  assert.equal(bestRows([unknown, row(7,'loss',0.09),beneficial])[0].id, 2);
  assert.equal(percent(beneficial.loss), '-30.00%');
});
