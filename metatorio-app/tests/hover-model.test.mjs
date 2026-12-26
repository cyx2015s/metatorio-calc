import test from 'node:test';
import assert from 'node:assert/strict';
import {detailStats, formatStat, statLabels} from '../src/lib/ui/hover-model.ts';

test('a projected machine keeps its intrinsic effects separate from rated speed and power', () => {
  const detail = {
    crafting_speed:1, energy_usage_j:100_000 / 60,
    calculation:{
      stats:[
        {key:'effect-base-speed', value:0.25, unit:'percent'},
        {key:'effect-base-consumption', value:-0.3, unit:'percent'},
      ],
      qualities:[{quality:'rare', stats:[{key:'crafting-speed', value:2, unit:'number'}]}],
    },
  };
  for (const [quality, speed] of [['normal', '1'], ['rare', '2']]) {
    const text = Object.fromEntries(detailStats(detail, quality).map(s => [statLabels[s.key], formatStat(s)]));
    assert.equal(text['制作速度'], speed);
    assert.equal(text['额定功耗'], '100 kW');
    assert.equal(text['设备基础速度修正'], '+25%');
    assert.equal(text['设备基础能耗修正'], '-30%');
  }
  assert.equal(formatStat({key:'effect-base-consumption', value:0, unit:'percent'}), '0%');
});
