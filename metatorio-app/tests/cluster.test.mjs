import assert from 'node:assert/strict';
import test from 'node:test';
import {
  describeLayoutComparison,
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

test('describeLayoutComparison computes adopted, unverified fallback, and baseline-better states', () => {
  const adopted = describeLayoutComparison({
    baseline_area: 120,
    candidate_area: 100,
    baseline_pipe_extent: 40,
    candidate_pipe_extent: 28,
    candidate_verified: true,
    used_candidate: true,
  });
  assert.equal(adopted.tone, 'ok');
  assert.equal(adopted.headline, '已采用聚类布局');
  assert.ok(adopted.areaDeltaPct !== null && Math.abs(adopted.areaDeltaPct - (-16.6667)) < 0.01);
  assert.equal(adopted.showPipeExtent, true);
  assert.equal(adopted.pipeDelta, -12);

  const failed = describeLayoutComparison({
    baseline_area: 120,
    candidate_area: 90,
    baseline_pipe_extent: 0,
    candidate_pipe_extent: 0,
    candidate_verified: false,
    used_candidate: false,
  });
  assert.equal(failed.tone, 'warn');
  assert.equal(failed.badge, '候选未通过校核');
  assert.equal(failed.showPipeExtent, false);

  const kept = describeLayoutComparison({
    baseline_area: 100,
    candidate_area: 110,
    baseline_pipe_extent: 12,
    candidate_pipe_extent: 15,
    candidate_verified: true,
    used_candidate: false,
  });
  assert.equal(kept.tone, 'muted');
  assert.equal(kept.badge, '保留原方案');
  assert.equal(kept.pipeDelta, 3);
});

test('a smaller but riskier layout explains why it was rejected', () => {
  const data = {baseline_area: 240, candidate_area: 200, baseline_pipe_extent: 10,
    candidate_pipe_extent: 9, candidate_verified: true, used_candidate: false};
  const view = describeLayoutComparison({...data, decision: 'MoreReverseTracks',
    baseline_reverse_tracks: 0, candidate_reverse_tracks: 2});
  assert.ok(view.areaDeltaPct < 0);
  assert.match(view.reason, /反向带从 0 条增加到 2 条/);
  const taps = describeLayoutComparison({...data, decision: 'MoreSplitTransfers',
    baseline_split_transfers: 2, candidate_split_transfers: 5});
  assert.match(taps.reason, /从 2 次增加到 5 次/);
  assert.equal(describeLayoutComparison({...data, decision: 'SamePlan'}).badge, '布局相同');
});
