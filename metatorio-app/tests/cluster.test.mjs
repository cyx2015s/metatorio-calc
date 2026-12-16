import assert from 'node:assert/strict';
import test from 'node:test';
import {
  parseClusterKey,
  summarizeClusterMembers,
} from '../src/lib/cluster.ts';

const dict = {
  'item:iron-plate': '铁板',
  'fluid:sulfuric-acid': '硫酸',
  'recipe:electronic-circuit': '电子电路',
  'resource:iron-ore': '铁矿',
  'tile:water': '水域',
  'item:yumako-seed': '油果种子',
  'item:nutrients': '营养素',
  'item:space-science-pack': '太空科技包',
};
const localize = (kind, name) => dict[`${kind}:${name}`] ?? name;

test('parseClusterKey resolves target, recipe, quality, and non-recipe prefixes', () => {
  assert.deepEqual(parseClusterKey('target:iron-plate@rare', localize), {
    label: '铁板',
    quality: 'rare',
    iconType: 'item',
    iconName: 'iron-plate',
    detailKind: 'item',
  });
  assert.deepEqual(parseClusterKey('target:sulfuric-acid', localize), {
    label: '硫酸',
    quality: null,
    iconType: 'fluid',
    iconName: 'sulfuric-acid',
    detailKind: 'fluid',
  });
  assert.deepEqual(parseClusterKey('electronic-circuit@epic', localize), {
    label: '电子电路',
    quality: 'epic',
    iconType: 'recipe',
    iconName: 'electronic-circuit',
    detailKind: 'recipe',
  });
  assert.deepEqual(parseClusterKey('mine:iron-ore', localize), {
    label: '铁矿',
    quality: null,
    iconType: 'entity',
    iconName: 'iron-ore',
    detailKind: 'resource',
    prefixTag: '采矿',
  });
  assert.deepEqual(parseClusterKey('extract:water', localize), {
    label: '水域',
    quality: null,
    iconType: 'tile',
    iconName: 'water',
    detailKind: 'tile',
    prefixTag: '抽取',
  });
  assert.deepEqual(parseClusterKey('plant:yumako-seed', localize), {
    label: '油果种子',
    quality: null,
    iconType: 'item',
    iconName: 'yumako-seed',
    detailKind: 'item',
    prefixTag: '种植',
  });
  assert.deepEqual(parseClusterKey('spoil:nutrients', localize), {
    label: '营养素',
    quality: null,
    iconType: 'item',
    iconName: 'nutrients',
    detailKind: 'item',
    prefixTag: '变质',
  });
  assert.deepEqual(parseClusterKey('launch:space-science-pack', localize), {
    label: '太空科技包',
    quality: null,
    iconType: 'item',
    iconName: 'space-science-pack',
    detailKind: 'item',
    prefixTag: '发射',
  });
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
