import test from 'node:test';
import assert from 'node:assert/strict';
import { summarizeEnergy, summarizePreviews, signedWatts } from '../src/lib/mechanics/energy-summary.ts';

const planet = name => ({kind:'planet',name});
const a = planet('a'), b = planet('b'), space = {kind:'space'};
const heat = temperature => ({HeatAt:{temperature}});
const net = (location, flow, amount) => ({resource:{location:location ?? null, flow}, amount});

test('electricity nets only within the same location and keeps both directions', () => {
  const {ports,supply,demand,summary} = summarizeEnergy([
    net(a,'Electricity',3e6), net(planet('a'),'Electricity',-2e6),
    net(b,'Electricity',-1e6),
    net(space,'Electricity',4e3), net(planet('space'),'Electricity',-4e3),
    net(space,'Heat',0), net(space,'Electricity',NaN),
  ]);
  assert.deepEqual(ports.map(p=>[p.location,p.amount]),[[a,1e6],[b,-1e6],[space,4e3],[planet('space'),-4e3]]);
  assert.deepEqual([supply,demand],[1004000,1004000]);
  assert.equal(summary,'电 4 处');
  assert.equal(summarizeEnergy([net(undefined,'Electricity',-1e6)]).summary,'电 −1 MW');
});

test('graded heat, ungraded heat and the purchase inlet never substitute for one another', () => {
  const {ports,supply,demand,summary} = summarizeEnergy([
    net(a,heat(300),4e6), net(a,heat(300),-1e6), net(b,heat(300),-3e6),
    net(a,heat(299.99999),-3e6), net(a,heat(300.00001),3e6),
    net(a,'Heat',1e6), net(a,'HeatSupply',-1e6),
    net(a,{FluidHeat:{filter:'steam'}},4e6), net(a,{FluidFuel:{filter:null}},3e5),
    net(b,{Pollution:{name:'pollution'}},3),
  ]);
  assert.deepEqual(ports.map(p=>[p.location,p.flow,p.amount]),[
    [a,heat(300),3e6],[b,heat(300),-3e6],[a,heat(299.99999),-3e6],[a,heat(300.00001),3e6],
    [a,'Heat',1e6],[a,'HeatSupply',-1e6],
  ]);
  assert.deepEqual([supply,demand],[0,0]);
  assert.equal(summary,'热 6 项 · 污染 1');
  assert.equal(summarizeEnergy([net(undefined,heat(500),73e3)]).summary,'热 +73 kW');
});

test('row estimates retain fractional amounts, report incomplete coverage and never supply missing LP totals', () => {
  const solar = {recommended_accumulators:0.5};
  const port = (location, flow, amount) => ({location, flow, amount});
  const estimate = summarizePreviews([
    {id:1,amount:0.5},{id:2,amount:0.25},{id:3,amount:9},{id:4,amount:1e-20},
  ].map(row => ({...row,mechanic:{}})),[
    {flows:[port(a,'Electricity',2e6)],solar},
    {flows:[port(a,'Electricity',-3e6),port(b,heat(400),9e6)]},
    null,
    {flows:[port(a,'Electricity',NaN)]},
  ]);
  assert.deepEqual(estimate.solar[1],solar);
  assert.deepEqual([estimate.generated,estimate.consumed,estimate.missing],[1e6,0.75e6,2]);
  assert.deepEqual(summarizeEnergy([]),{ports:[],supply:0,demand:0,summary:''});
  assert.equal(signedWatts(-6e-19),'−6.000e-19 W');
});
