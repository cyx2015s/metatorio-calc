import assert from 'node:assert/strict';
import test from 'node:test';
import { clusterZone, summarizeClusterMembers } from '../src/lib/cluster.ts';
import { indexProcesses } from '../src/lib/mechanics/processes.ts';

const dict = {
  'item:gear': '齿轮',
  'item:gear@rare': '带标记齿轮',
  'fluid:gear': '齿轮油',
  'recipe:target:gear@rare': '异名配方',
  'resource:iron-ore': '铁矿',
  'tile:water': '水域',
  'item:yumako-seed': '油果种子',
  'item:nutrients': '营养素',
  'item:space-science-pack': '太空科技包',
  'quality:rare': '稀有',
};
const localize = (kind, name) => dict[`${kind}:${name}`] ?? name;
const graded = (id, quality = 'normal') => ({id, quality});

test('cluster anchors distinguish literal @, quality and fluid grades in the same namespace', () => {
  const show = (flow, location=null, dimensions) => clusterZone({name:'target:gear@rare', anchor:{flow:{flow, location, dimensions}}}, new Map(), localize);
  const literal = show({Item:graded('gear@rare')});
  const rare = show({Item:graded('gear', 'rare')});
  assert.equal(literal.label, '带标记齿轮');
  assert.equal(literal.iconName, 'gear@rare');
  assert.equal(literal.quality, 'normal');
  assert.equal(rare.label, '齿轮');
  assert.equal(rare.quality, 'rare');
  assert.match(rare.fullLabel, /稀有/);
  const oil = show({Fluid:{name:'gear',temperature:[15,200]}});
  const lane = member => [{axis:{namespace:'logistics',id:'line',revision:1},member}];
  const fuel = {Fluid:{name:'gear',temperature:[15,200]}};
  const north = show(fuel, {kind:'space'}, lane('north'));
  assert.notEqual(north.fullLabel, show(fuel, {kind:'space'}, lane('south')).fullLabel);
  assert.notEqual(north.fullLabel, show(fuel, null, lane('north')).fullLabel);
  assert.equal(oil.iconType, 'fluid');
  assert.equal(oil.label, '齿轮油');
  assert.match(oil.fullLabel, /15～200℃/);
  assert.notEqual(oil.fullLabel, show({Fluid:{name:'gear',temperature:[15,15]}}).fullLabel);
});

test('cluster headings use the same primary prototype and process as the row editor', () => {
  const process = {provider:'p@q', revision:1, id:'tap'};
  const machine = graded('pump');
  const index = indexProcesses([{process, machine, title:'抽取', tile:'water'}], localize);
  for (const [mechanic, label, detailKind] of [
    [{type:'recipe', recipe:graded('target:gear@rare', 'epic')}, '异名配方', 'recipe'],
    [{type:'mining', resource:'iron-ore'}, '铁矿', 'resource'],
    [{type:'plant', item:graded('yumako-seed')}, '油果种子', 'item'],
    [{type:'spoil', item:graded('nutrients')}, '营养素', 'item'],
    [{type:'item-launch', item:graded('space-science-pack')}, '太空科技包', 'item'],
    [{type:'process', machine, process}, '抽取 · 水域', 'entity'],
  ]) {
    const view = clusterZone({name:'opaque', anchor:{mechanic:0}}, new Map([[0,{mechanic}]]), localize, index);
    assert.equal(view.label, label);
    assert.equal(view.detailKind, detailKind);
    if (mechanic.type === 'recipe') assert.equal(view.quality, 'epic');
  }
});

test('third-party captions and missing references never imply a prototype', () => {
  for (const anchor of [undefined, {mechanic:42}]) {
    const name = 'target:gear@rare';
    const view = clusterZone({name, anchor}, new Map(), localize);
    assert.equal(view.fullLabel, name);
    assert.equal(view.iconName, undefined);
  }
});

test('summarizeClusterMembers aggregates machine totals, split count, and unique ids', () => {
  const stats = summarizeClusterMembers([
    { mechanic: 1, name: 'electronic-circuit', machines: 4.5, share: 1 },
    { mechanic: 2, name: 'iron-plate', machines: 2.25, share: 0.4 },
    { mechanic: 2, name: 'iron-plate', machines: 0.75, share: 0.1 },
  ]);
  assert.equal(stats.memberCount, 3);
  assert.equal(stats.distinctMechanics, 2);
  assert.equal(stats.totalMachines, 7.5);
  assert.equal(stats.splitCount, 2);
  assert.deepEqual(stats.mechanicIds, [1, 2]);
});
