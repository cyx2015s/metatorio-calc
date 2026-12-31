import { sourceRows } from '../src/lib/mechanics/sources.ts';
import test from 'node:test';
import assert from 'node:assert/strict';
import { physicalFlows } from '../src/lib/mechanics/rates.ts';
import { flowObjectKey } from '../src/lib/flow-key.ts';
import {
  matchesFlow, matchesMechanic, MechanicFlowCache, MechanicFlowPages, FLOW_PAGE_SIZE,
  traceFilter,
} from '../src/lib/mechanic-filter.ts';

const item = (id, quality = 'normal') => ({Item: {id, quality}});
const fluid = (name, min, max = min) => ({Fluid: {name, temperature: [min, max]}});
const deferred = () => { let resolve, reject; const promise = new Promise((a,b) => {resolve=a;reject=b}); return {promise,resolve,reject}; };

for (const quality of ['normal', 'rare', 'legendary', 'mod-quality']) {
  test(`item wildcard includes ${quality}; exact quality remains restrictive`, () => {
    assert.ok(matchesFlow(item('iron',quality), {flow:item('iron')}));
    assert.equal(matchesFlow(item('iron',quality), {flow:item('iron'),quality:'rare'}), quality==='rare');
    assert.ok(!matchesFlow(item('copper',quality), {flow:item('iron')}));
    assert.ok(!matchesFlow({Entity:{id:'iron',quality}}, {flow:item('iron')}));
    assert.ok(!matchesFlow({VirtualScience:'iron'}, {flow:item('iron')}));
  });
}
test('fluid identity ignores temperatures unless explicitly refined', () => {
  for (const range of [[15,15],[165,165],[165,500],[-273,100000]]) {
    assert.ok(matchesFlow(fluid('steam',...range), {flow:fluid('steam',0)}));
    assert.equal(matchesFlow(fluid('steam',...range), {flow:fluid('steam',0),temperature:[165,500]}), range[0]===165 && range[1]===500);
  }
  assert.ok(!matchesFlow(fluid('water',165), {flow:fluid('steam',165)}));
  const traced = traceFilter(fluid('water', -0.25, 0));
  assert.ok(matchesFlow(fluid('water', -0.25, -0), traced));
  assert.ok(!matchesFlow(fluid('water', -0.25, 0.01), traced));
  assert.ok(!matchesFlow(fluid('water', 0, 0), traced));
});
test('heterogeneous flows retain their identities and fuel constraints', () => {
  const flows = ['Electricity','Heat','RocketSlotCapacity','RocketWeightCapacity',
    {VirtualScience:'science'}, {Pollution:{name:'pollution'}}, {Custom:{name:'pollution'}},
    {FluidHeat:{filter:'steam'}}, {FluidFuel:{filter:'steam'}},
    {ItemFuel:{category:['chemical'],has_burnt_result:false}},
    {ItemFuelSupply:{category:['chemical'],has_burnt_result:false}},
  ];
  assert.equal(new Set(flows.map(flowObjectKey)).size, flows.length);
  for (const flow of flows) assert.ok(matchesFlow(flow,{flow}));
  for (const kind of ['ItemFuel', 'ItemFuelSupply']) {
    const forward = {[kind]: {category:['a','b']}};
    const reversed = {[kind]: {category:['b','a'], has_burnt_result:false}};
    assert.equal(flowObjectKey(forward), flowObjectKey(reversed));
    assert.ok(matchesFlow(forward, {flow:reversed}));
    assert.ok(matchesFlow(forward, {flow:{[kind]: {category:['a','b','a'],has_burnt_result:false}}}));
    assert.ok(!matchesFlow(forward, {flow:{[kind]: {category:['a','c']}}}));
  }
  assert.notEqual(flowObjectKey({ItemFuel:{category:['a']}}), flowObjectKey({ItemFuel:{category:['a'],has_burnt_result:true}}));
});
test('input/output are signed nonzero net flows and combined with AND', () => {
  const flows = [{flow:item('ore'),amount:-2}, {flow:item('iron','rare'),amount:1}, {flow:'Heat',amount:0}];
  const input = {flow:item('ore')}, output = {flow:item('iron')};
  assert.ok(matchesMechanic(flows,input,output));
  assert.ok(matchesMechanic(flows,null,output));
  assert.ok(matchesMechanic(flows,input,null));
  assert.ok(!matchesMechanic(flows,output,null));
  assert.ok(!matchesMechanic(flows,null,input));
  assert.ok(!matchesMechanic(flows,input,{...output,quality:'normal'}));
  assert.ok(!matchesMechanic(flows,null,{flow:'Heat'}));
  assert.ok(matchesMechanic([],null,null));
  assert.ok(!matchesMechanic([],input,null));
});
test('signed cargo legs match the traced port, independently of the row planet', () => {
  const a = {kind:'planet', name:'a'}, b = {kind:'planet', name:'b'}, space = {kind:'space'};
  const flow = item('iron', 'rare');
  const route = (from, to) => [{flow,location:from,amount:-1}, {flow,location:to,amount:1}];
  const launch = route(a, space), drop = route(space, b);
  const orbit = traceFilter(flow, {kind:'space'});
  assert.ok(matchesMechanic(launch, traceFilter(flow,a), orbit));
  assert.ok(matchesMechanic(drop, orbit, traceFilter(flow,b)));
  assert.ok(!matchesMechanic(launch, orbit, null));
  assert.ok(!matchesMechanic(drop, null, orbit));
  assert.ok(!matchesMechanic(drop, null, traceFilter(flow,a)));
  assert.ok(!matchesMechanic(launch, null, traceFilter(item('iron'),space)));
  assert.ok(!matchesMechanic([{flow,amount:1}], null, orbit));
  assert.ok(matchesMechanic(drop, null, {flow}), 'manual selection can still match every location');
  assert.ok(matchesMechanic(launch, null, {flow}));
});
test('location refines the existing temperature and power filters', () => {
  const planet = {kind:'planet', name:'space'}, space = {kind:'space'};
  const steam = fluid('steam',165);
  const flows = [{flow:steam,amount:-1,location:planet}, {flow:'Electricity',amount:1,location:planet}];
  const demand = traceFilter(steam, planet), output = traceFilter('Electricity', planet);
  assert.ok(matchesMechanic(flows, demand, output));
  assert.ok(!matchesMechanic(flows, traceFilter(fluid('steam',15,165),planet), output));
  assert.ok(!matchesMechanic(flows, demand, traceFilter('Electricity',space)));
  assert.ok(matchesMechanic(flows, demand, traceFilter('Electricity')));
});
test('card and filter requests deduplicate, successful empty flows stay cached', async () => {
  const cache = new MechanicFlowCache(), result = deferred(); let calls=0;
  const load = () => { calls++; return result.promise; };
  const first = cache.get('p:f:1','config',load), second = cache.get('p:f:1','config',load);
  assert.equal(first,second);
  result.resolve([]);
  assert.deepEqual(await first,[]);
  assert.deepEqual(await cache.get('p:f:1','config',load),[]);
  assert.equal(calls,1);
});
test('failures retry; stale rejection cannot evict newer config/environment data', async () => {
  const cache = new MechanicFlowCache(), old = deferred();
  const failed = cache.get('mechanic','old-environment',()=>old.promise);
  const fresh = [{flow:'Heat',amount:-5}];
  assert.equal(await cache.get('mechanic','new-environment',async()=>fresh),fresh);
  old.reject(Error('obsolete'));
  await assert.rejects(failed,/obsolete/);
  assert.equal(await cache.get('mechanic','new-environment',()=>{throw Error('must be cached')}),fresh);
  await assert.rejects(cache.get('other','config',async()=>{throw Error('network')}),/network/);
  assert.equal(await cache.get('other','config',async()=>fresh),fresh);
});
test('clear invalidates pending data; keys isolate projects, factories and contexts', async () => {
  const cache = new MechanicFlowCache(), old = deferred();
  const stale = cache.get('ctx:p:f:1','config',()=>old.promise);
  cache.clear();
  const fresh = [{flow:'Electricity',amount:10}];
  await cache.get('ctx:p:f:1','config',async()=>fresh);
  old.resolve([]); await stale;
  assert.equal(await cache.get('ctx:p:f:1','config',()=>{throw Error('cached')}),fresh);
  assert.deepEqual(await cache.get('ctx:p:other-factory:1','config',async()=>[]),[]);
});

const request = (project, factory, revision) => ({
  session: 'a', project, scope: factory, revision, context_generation: 4,
});

test('flow pages coalesce misses, keep caller order and scope and bound concurrent work', async () => {
  const requests = [], first = deferred();
  const pages = new MechanicFlowPages(async ({ project, scope: factory, revision }, rows) => {
    requests.push({project, factory, revision, rows});
    if (requests.length === 1) await first.promise;
    return rows.map(([index, id]) => ({id, flows:[[{location:null,flow:'Heat'},index + id]]}));
  });
  const all = Array.from({length:FLOW_PAGE_SIZE + 2}, (_,i) => pages.get(request(2, 3, 9), i, 1000+i));
  const other = [pages.get(request(2, 3, 10), 0, 5), pages.get(request(2, 4, 9), 0, 5), pages.get(request(1, 3, 9), 0, 5)];
  await Promise.all(other);
  assert.deepEqual(requests.map(r => [r.project, r.factory, r.revision, r.rows.length]), [
    [2,3,9,FLOW_PAGE_SIZE],[2,3,10,1],[2,4,9,1],[1,3,9,1],
  ]);
  first.resolve();
  const answers = await Promise.all(all);
  assert.deepEqual(answers.map(row => row.flows[0].amount), all.map((_, i) => 1000 + 2*i));
  assert.equal(requests.at(-1).rows.length, 2);
});

test('a missing row, empty expansion and failed page have distinct retry behavior', async () => {
  const cache = new MechanicFlowCache(), calls = [];
  const pages = new MechanicFlowPages(async (_request, rows) => {
    calls.push(rows.map(row => row[1]));
    if (calls.length === 1) return [{id:1,flows:[]}, null];
    if (calls.length === 2) throw Error('transport');
    if (calls.length === 3) return [];
    return [{id:2,flows:[[{location:null,flow:'Heat'},12]]}];
  });
  const read = id => cache.get(String(id),'cfg', async () => (await pages.get(request(2,3,9),id-1,id)).flows, 9);
  const [empty, missing] = await Promise.allSettled([read(1), read(2)]);
  assert.deepEqual(empty, {status:'fulfilled',value:[]});
  assert.equal(missing.status, 'rejected');
  await assert.rejects(read(2), /transport/);
  await assert.rejects(read(2), /行数/);
  assert.deepEqual(await read(2), [{flow:'Heat',amount:12}]);
  assert.deepEqual(await read(1), []);
  assert.deepEqual(calls, [[1,2],[2],[2],[2]]);
});

test('an obsolete in-flight page cannot poison a newer revision with the same inputs', async () => {
  const cache = new MechanicFlowCache(), old = deferred();
  const stale = cache.get('id','config', () => old.promise, 2);
  const fresh = [{flow:'Heat',amount:17}];
  assert.equal(await cache.get('id','config', async () => fresh, 3), fresh);
  old.reject(Error('stale revision'));
  await assert.rejects(stale);
  assert.equal(await cache.get('id','config', () => {throw Error('must reuse')}, 4), fresh);
});

test('located pages keep solar and locations; a bad or missing row fails independently and retries', async () => {
  const planet = {kind:'planet', name:'vulcanus'}, space = {kind:'space'};
  const solar = {average_power:24000};
  const transfer = [{location:planet,flow:item('ore','rare')}, {location:space,flow:item('ore','rare')}];
  assert.deepEqual(sourceRows(transfer), transfer);
  assert.deepEqual(sourceRows([{flow:'Heat',location:null}]),[{flow:'Heat'}]);
  assert.throws(() => sourceRows([{flow:'Heat',location:{kind:'planet',name:''}}]));
  const flows = transfer.map(({location, flow},i) => [{location,flow},i ? 1 : -1]);
  const good = id => ({id,flows,solar_balance:solar,error:null});
  const calls = [];
  const pages = new MechanicFlowPages(async (_request, rows) => {
    calls.push(rows);
    return calls.length === 1 ? [
      good(8), null, good(44), {...good(11),error:'禁用设备'},
      {...good(12),flows:[[{location:{kind:'planet'},flow:'Heat'},2]]},
      {id:13,flows:[],returns:[[{location:planet,flow:fluid('water',15)},-2,2]],solar_balance:null,error:null},
    ] : rows.map(([,id]) => good(id));
  });
  const cache = new MechanicFlowCache();
  const read = id => cache.get(String(id),'v1', () => pages.get({...request(1,2,3),scope:12},id-8,id), 3);
  const [ok,missing,wrong,refused,malformed,empty] = await Promise.allSettled([8,9,10,11,12,13].map(read));
  assert.deepEqual(ok.value.flows, [{...transfer[0],amount:-1},{...transfer[1],amount:1}]);
  assert.deepEqual(ok.value.solar, solar);
  assert.deepEqual(empty.value.flows, []);
  assert.deepEqual(empty.value.returns, [[{location:planet,flow:fluid('water',15)},-2,2]]);
  assert.equal(empty.value.solar, null);
  assert.match(missing.reason.message, /机制不存在/);
  assert.match(wrong.reason.message, /不匹配/);
  assert.match(refused.reason.message, /禁用设备/);
  assert.match(malformed.reason.message, /地点/);
  await Promise.all([8,9,10,11,12,13].map(read));
  assert.deepEqual(calls[1], [[1,9],[2,10],[3,11],[4,12]]);
});

test('same numeric IDs never batch across worlds, catalogs or factories and every local reply is addressed', async () => {
  const base = request(1,2,3);
  const calls = [];
  const pages = new MechanicFlowPages(async (req, rows) => {
    calls.push([req, rows]);
    return rows.map(([i,id]) => ({id:i===2 ? id+1 : id, flows:i===3 ? [[{location:{kind:'space'},flow:'Heat'},1]] : [],
      solar_balance:i===0 ? {average_power:24} : null}));
  });
  const all = [base, {...base,session:'b'}, {...base,context_generation:9}, {...base,scope:12}];
  const values = await Promise.all(all.map(req=>pages.get(req,0,1)));
  assert.deepEqual(calls.map(([req])=>req),all);
  assert.ok(values.every(value=>value.solar.average_power===24));
  await assert.rejects(pages.get(base,2,1),/不匹配/);
  assert.deepEqual((await pages.get(base,3,1)).flows,[{location:{kind:'space'},flow:'Heat',amount:1}]);
});

test('a cached row preserves net arithmetic and filters both physical directions until replaced', async () => {
  const tiny = 5e-13;
  const die = item('die','rare');
  const site = {kind:'planet', name:'mill:1'};
  const batches = [];
  const pages = new MechanicFlowPages(async ({revision}, rows) => {
    batches.push(rows);
    return rows.map(([,id]) => {
      if (id === 1) return {id,flows:null};
      if (id === 2) return revision < 5 ? {id,flows:[],returns:[[{location:site,flow:die},-2,2]]} : {id,flows:[[{location:site,flow:die},-1]]};
      return {id,flows:[[{location:null,flow:'Heat'},tiny]],returns:[[{location:null,flow:'Heat'},-1,1+tiny]]};
    });
  });
  const cache = new MechanicFlowCache();
  const read = (id, revision, config = 'draft') =>
    cache.get(String(id),config,() => pages.get(request(1,2,revision),id-1,id),revision);
  for (const revision of [3,4]) {
    const [draft, empty, trace] = await Promise.all([1,2,3].map(id => read(id,revision)));
    assert.equal(draft.flows,null);
    assert.deepEqual(empty.flows,[]);
    assert.deepEqual(empty.returns,[[{location:site,flow:die},-2,2]]);
    const atSite = {flow:die, location:site};
    assert.ok(matchesMechanic(physicalFlows(empty), atSite, atSite));
    assert.ok(!matchesMechanic(physicalFlows(empty), atSite, {...atSite,location:{kind:'space'}}));
    assert.deepEqual(trace.flows,[{flow:'Heat',amount:tiny}]);
    assert.deepEqual(trace.returns,[[{location:null,flow:'Heat'},-1,1+tiny]]);
    assert.deepEqual(physicalFlows(trace).map(port => port.amount), [-1,1+tiny]);
    assert.ok(matchesMechanic(physicalFlows(trace), {flow:'Heat'}, {flow:'Heat'}));
  }
  const changed = await read(2,5,'replacement');
  assert.equal(changed.returns,undefined);
  assert.ok(matchesMechanic(physicalFlows(changed), {flow:die}, null));
  assert.ok(!matchesMechanic(physicalFlows(changed), null, {flow:die}));
  assert.deepEqual(batches, [[[0,1],[1,2],[2,3]], [[1,2]]]);
});
