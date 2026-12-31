import test from 'node:test';
import {routes} from './route-fixture.cjs';
import { indexProcesses } from '../src/lib/mechanics/processes.ts';
import assert from 'node:assert/strict';
import { MechanicFlowPages } from '../src/lib/mechanic-filter.ts';
import { summarizePreviews } from '../src/lib/mechanics/energy-summary.ts';
import { modulesLabel, usageLabel } from '../src/lib/ui/analysis/analysis.ts';
import { activeMechanics, aggregateBomBucket, bomQuantity, buildingsFor, groupEntriesByLocation, transportRows } from '../src/lib/mechanics/bom.ts';

const ref = (id, quality = 'normal') => ({id, quality});
const a = {kind:'planet', name:'a'}, b = {kind:'planet', name:'b'}, space = {kind:'space'};
const tower = (changes = {}) => ({
  beacon:ref('tower'), count:1, share:1, modules:[[ref('speed'),1]], ...changes,
});
const line = (id, amount, location, beacons) => ({
  id, enabled:true, location, amount,
  mechanic:{type:'recipe', machine:ref('furnace'), modules:{modules:[ref('speed')], beacons}},
});
function billFor(rows, solar = {}) {
  const expanded = rows.map(({id}) => ({flows: [], solar: solar[id]}));
  return aggregateBomBucket(rows, summarizePreviews(rows, expanded));
}

const counts = rows => rows.map(({id,quality,exact,ceil}) => [id,quality,exact,ceil]);

test('a process consumes its recorded equipment once regardless of provider, preserving grade and per-row rounding', () => {
  const rows = ['community', 'third-party', 'community'].map((provider, i) => ({
    id:i+1, amount:0.25, location:i ? a : b, mechanic:{
      type:'process', process:{provider,id:'mode-'+i,revision:3}, machine:ref('device', i===2 ? 'normal':'rare'),
    },
  }));
  assert.deepEqual(counts(buildingsFor(rows)), [['device','rare',0.5,2],['device','normal',0.25,1]]);
  const bill = billFor(rows);
  assert.deepEqual(counts(bill.buildings), counts(buildingsFor(rows)));
  assert.ok(bill.buildings.every(row => row.kind === 'entity' && !row.estimated));
  assert.deepEqual(groupEntriesByLocation(rows).map(g => counts(buildingsFor(g.entries))), [
    [['device','normal',0.25,1],['device','rare',0.25,1]], [['device','rare',0.25,1]],
  ]);
});

test('one physical entity used by a recipe and a process is one inventory type in either row order', () => {
  const furnace = line(1, 0.25, a, []);
  const custom = {id:2,amount:0.5,location:a,mechanic:{
    type:'process', process:{provider:'mod',id:'reheat',revision:1}, machine:ref('furnace'),
  }};
  const rows = buildingsFor([furnace, custom]);
  assert.deepEqual(rows, buildingsFor([custom, furnace]));
  assert.deepEqual(counts(rows), [['furnace','normal',0.75,2]]);
  furnace.mechanic.modules.modules = [ref('furnace')]; // separate item namespace
  const bill = billFor([furnace,custom]);
  assert.deepEqual(bill.buildings, rows);
  assert.deepEqual(counts(bill.machineModules), [['furnace','normal',0.25,1]]);
  const solar = {id:3,amount:1,mechanic:{type:'solar',machine:ref('panel'),accumulator:ref('accumulator')}};
  const reserve = {id:4,amount:0.5,mechanic:{
    type:'process', process:{provider:'grid',id:'reserve',revision:1}, machine:ref('accumulator'),
  }};
  const mixed = buildingsFor([reserve,solar], {3:{continuous_daylight:false,recommended_accumulators:1.25}});
  assert.deepEqual(counts(mixed), [['accumulator','normal',1.75,3],['panel','normal',1,1]]);
  assert.equal(mixed[0].estimated, true);
});

test('global inventory sums local installation counts, never shares across planets or space', () => {
  const rows = [a,b,space].map((loc,i) => line(i,0.5,loc,[tower()]));
  const global = billFor(rows);
  for (const kind of ['buildings','machineModules','beacons','beaconModules']) {
    const parts = groupEntriesByLocation(rows).map(g => billFor(g.entries)[kind][0]);
    assert.equal(global[kind][0].exact,1.5);
    assert.equal(global[kind][0].ceil,3);
    assert.equal(global[kind][0].ceil,parts.reduce((n,part)=>n+part.ceil,0));
  }
});

test('coverage estimates use installed machines, respect one receiver and count modules on whole towers', () => {
  const eight = tower({count:8, modules:[[ref('speed'),16]]});
  const plain = billFor([line(1,0.5,undefined,[eight])]);
  assert.deepEqual(counts(plain.beacons),[['tower','normal',4,8]]);
  assert.deepEqual(counts(plain.beaconModules),[['speed','normal',8,16]]);
  const shared = billFor([line(1,0.5,a,[{...eight,share:4}])]);
  assert.deepEqual(counts(shared.beacons),[['tower','normal',1,8]]);
  assert.deepEqual(counts(shared.beaconModules),[['speed','normal',2,16]]);
  const three = billFor([line(1,2.5,a,[tower({share:2,modules:[[ref('speed'),2]]})])]);
  assert.deepEqual(counts(three.beacons),[['tower','normal',1.25,2]]);
  assert.deepEqual(counts(three.beaconModules),[['speed','normal',2.5,4]]);
});

test('only matching tower and module configurations pool, independent of duplicate stacks and order', () => {
  const speed = ref('speed'), efficiency = ref('efficiency');
  const first = tower({share:4, modules:[[speed,1],[efficiency,1],[speed,1]]});
  const same = tower({share:4, modules:[[efficiency,1],[speed,2]]});
  const both = billFor([line(1,1,a,[first]),line(2,1,a,[same])]);
  assert.deepEqual(counts(both.beacons),[['tower','normal',0.5,1]]);
  assert.deepEqual(counts(both.beaconModules),[['speed','normal',1,2],['efficiency','normal',0.5,1]]);
  const doubled = billFor([line(1,1,a,[first,same])]);
  assert.deepEqual(counts(doubled.beacons),[['tower','normal',0.5,2]]);
  const mixed = billFor([line(1,0.5,a,[
    tower({share:8}), tower({share:8,beacon:ref('other')}), tower({share:8,beacon:ref('tower','rare')}),
    tower({share:8,modules:[[ref('speed','rare'),1]]}), tower({share:8,modules:[]}),
  ])]);
  assert.equal(mixed.beacons.reduce((n,row)=>n+row.ceil,0),5);
  assert.deepEqual(counts(mixed.beaconModules),[['speed','normal',0.1875,3],['speed','rare',0.0625,1]]);
});

test('small nonzero loads and fractional accumulators survive; cargo stays in items per second', () => {
  const machine=ref('loader','rare');
  const catalog=indexProcesses([routes[0],{...routes[1],machine,route:{...routes[1].route,rate:2.5}}],(_kind,id)=>id);
  const rocket = {type:'process',process:routes[0].process,peer:{kind:'space'},item:ref('iron')};
  const entries = [
    {id:1,enabled:true,location:a,mechanic:rocket},
    {id:2,enabled:true,location:b,mechanic:{...rocket,process:routes[1].process,machine}},
    {id:3,enabled:true,location:a,mechanic:{type:'item-launch',item:rocket.item}},
    {id:4,enabled:true,location:b,mechanic:{type:'solar',machine:ref('panel'),accumulator:ref('battery')}},
  ];
  const loads = new Map([[1,{amount:1e-20}],[2,{amount:3}],[3,{amount:1}],[4,{amount:1e-12}]]);
  const active = activeMechanics(entries,loads);
  assert.deepEqual(active.map(row=>row.id),[1,2,3,4]);
  assert.equal(activeMechanics([{...entries[0],enabled:false}],loads).length,0);
  for (const amount of [0,-1,NaN,Infinity,undefined]) {
    assert.deepEqual(activeMechanics(entries,new Map([[1,{amount}]])),[]);
  }
  const bill = billFor(active,{4:{continuous_daylight:false,recommended_accumulators:0.5}});
  assert.deepEqual(transportRows(active,catalog).map(t=>[t.process,t.rate,t.location]),
    [[routes[1].process,7.5,b],[routes[0].process,1e-20,a]]);
  assert.equal(bomQuantity(1e-20 * 60),'6.000e-19');
  assert.deepEqual(counts(buildingsFor(active)),[['loader','rare',3,3],['panel','normal',1e-12,1]]);
  assert.deepEqual(counts(bill.buildings),[['loader','rare',3,3],['panel','normal',1e-12,1],['battery','normal',5e-13,1]]);
  assert.equal(bill.buildings.find(row=>row.id==='battery').estimated,true);
  assert.equal(buildingsFor(active,{4:{continuous_daylight:true,recommended_accumulators:1}}).length,2);
});

test('a translation collision cannot merge different installed module variants', () => {
  const a = ref('boost-a', 'rare'), b = ref('boost-b', 'rare'), c = ref('boost-b', 'epic');
  const config = {
    modules: [a, b, {...a}, c],
    beacons: [tower({ modules: [[a, 1], [b, 1], [{...b}, 1]] })],
  };
  const mechanic = {type:'recipe', recipe:ref('plate'), machine:ref('mill'), modules:config};
  const entries = [{id:1, enabled:true, mechanic}];
  const active = activeMechanics(entries, new Map([[1, {amount:1}]]));
  const inventory = billFor(active);
  const quantities = rows => rows.map(({id, quality, exact}) => [id, quality, exact]).sort();
  assert.deepEqual(quantities(inventory.machineModules), [
    ['boost-a', 'rare', 2], ['boost-b', 'epic', 1], ['boost-b', 'rare', 1],
  ]);
  assert.deepEqual(quantities(inventory.beaconModules), [
    ['boost-a', 'rare', 1], ['boost-b', 'rare', 2],
  ]);
  const ambiguous = (kind, id) => ({module:'增益',quality:'高阶'}[kind] ?? id);
  // Price details and the frontier summary must distinguish the same
  // physical keys even when both the item and quality names collide.
  for (const label of [modulesLabel(config, ambiguous), usageLabel({column:{mechanic}}, ambiguous)]) {
    assert.match(label, /boost-a[^×]*rare[^×]*×2/u);
    assert.match(label, /boost-b[^×]*rare[^×]*×1/u);
    assert.match(label, /boost-b[^×]*epic[^×]*×1/u);
    assert.match(label, /boost-b[^×]*rare[^×]*×2/u);
  }
});

test('one preview supplies electricity and the actual loadout, while inactive templates stay editable', async () => {
  const saved = [1, 2, 3, 4].map(id => line(id, 0, id === 2 ? b : a, [tower()]));
  const rows = activeMechanics(saved, new Map([[1,{amount:1.0000005}], [2,{amount:0.5}],
    [3,{amount:1}], [4,{amount:2}]]));
  const originals = structuredClone(saved);
  const pages = new MechanicFlowPages(async (_, batch) => batch.map(([i, id]) => {
    if (id === 4) return {id, flows: null};
    return {id, flows: [[{location:rows[i].location,flow:'Electricity'},id === 2 ? -1000 : -500]],
      reception: {modules: id === 1, beacons: id === 2}};
  }));
  const request = {session:'s', project:1, scope:2, revision:1, context_generation:1};
  const expansions = await Promise.all(rows.map((row, i) => pages.get(request, i, row.id)));
  const preview = summarizePreviews(rows, expansions);
  const bill = aggregateBomBucket(rows, preview);
  assert.equal(preview.missing,1);
  assert.equal(preview.restricted,3);
  assert.equal(preview.consumed, 1500.00025);
  // The third machine rejects both channels. The fourth has no verified
  // expansion. Their primary machines are known, their saved towers aren't installed.
  assert.deepEqual(bill.buildings.map(row => row.ceil), [6]);
  assert.deepEqual(counts(bill.machineModules), [['speed','normal',1.0000005,2]]);
  assert.deepEqual(counts(bill.beacons), [['tower','normal',0.5,1]]);
  assert.deepEqual(counts(bill.beaconModules), [['speed','normal',0.5,1]]);
  assert.deepEqual(aggregateBomBucket(rows, null).beacons, []);
  const labels = rows.slice(0,3).map((row,i) => usageLabel(
    {column:row, reception:expansions[i].reception}, (_kind,id) => id));
  assert.match(labels[0], /speed ×1/);
  assert.doesNotMatch(labels[0], /tower/);
  assert.match(labels[1], /tower ×1.*speed ×1/);
  assert.doesNotMatch(labels[2], /tower|speed/);
  assert.deepEqual(saved, originals);
});
