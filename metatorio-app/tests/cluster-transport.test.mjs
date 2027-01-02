import ELK from 'elkjs/lib/elk.bundled.js';
import test from 'node:test';
import {routes} from './route-fixture.cjs';
import assert from 'node:assert/strict';
import {buildNetwork,networkFlowTarget} from '../src/lib/mechanics/network.ts';
import {layoutLocations} from '../src/lib/mechanics/location-layout.ts';
import {visibleRows} from '../src/lib/mechanics/located.ts';

const planet=name=>({kind:'planet',name}),space={kind:'space'},nauvis=planet('nauvis'),fulgora=planet('fulgora');
const item={Item:{id:'iron-plate',quality:'rare'}};
const transport=(id,mode,location)=>({id,enabled:true,location,mechanic:{type:'process',process:mode.process,peer:space,item:item.Item}});
const local=(id,location)=>({id,enabled:true,location,mechanic:{type:'recipe',fuel:null,modules:{modules:[],beacons:[]},recipe:{id:'iron',quality:'rare'},machine:{id:'furnace',quality:'normal'}}});
const flow=(location,amount)=>({flow:item,location,amount});
const entries=[transport(1,routes[0],nauvis),transport(2,routes[1],fulgora),local(3,nauvis),local(4,fulgora)];
const index=new Map([[1,[flow(nauvis,-1),{location:nauvis,flow:'RocketWeightCapacity',amount:-50000},flow(space,1)]],
  [2,[flow(space,-1),flow(fulgora,1)]],[3,[flow(nauvis,4)]],[4,[flow(fulgora,-4)]]]);
const loads = new Map([[1,{amount:3}],[2,{amount:2}],[3,{amount:5}],[4,{amount:7}]]);
function build(extra={}) {
  return buildNetwork({entries,index,visibleIds:null,
    solutions:loads,solved:true,
    targets:[],externalInputs:[],implicitInputs:[],localize:(_k,n)=>n,timeScale:'seconds',mergeRecipes:false,
    collapse:false,showUtilities:true,onlyEnabled:false,...extra});
}
for(const collapse of [false,true])test(`location layout preserves the three-stop chain with collapse=${collapse}`,async()=>{
  const model=build({collapse}), elk=new ELK();
  const laid=await layoutLocations(model,graph=>elk.layout(graph));
  assert.equal(laid.positions.size,model.nodes.length);
  assert.ok(model.nodes.every(n=>Number.isFinite(laid.positions.get(n.id).x)));
  assert.ok(model.edges.some(e=>e.target==='m:1'&&e.flow==='RocketWeightCapacity'));
  const leg = networkFlowTarget(model,{flow:item,location:space});
  const node = model.nodes.find(n=>n.id===leg);
  if (collapse) {
    const edge = model.edges.find(e=>e.id===leg);
    assert.notEqual(laid.owner.get(edge.source),laid.owner.get(edge.target));
    assert.deepEqual([edge.source,edge.target],['m:1','m:2']);
    assert.match(model.edges.find(e=>e.source==='m:3'&&e.target==='m:1').label,/产 20\/s → 耗 3\/s/);
    assert.match(model.edges.find(e=>e.source==='m:2'&&e.target==='m:4').label,/产 2\/s → 耗 28\/s/);
  } else {
    assert.deepEqual(node.location,space);
    assert.notEqual(laid.owner.get(node.id),laid.owner.get('m:1'));
    assert.notEqual(laid.owner.get(node.id),laid.owner.get('m:2'));
  }
});
test('ordinary network still includes the full transport chain and leaves cached inputs intact',()=>{
  const before=JSON.stringify([...index]),shown=build({collapse:true});
  assert.ok(shown.edges.some(e=>e.source==='m:1'&&e.target==='m:2'));
  assert.equal(JSON.stringify([...index]),before);
  assert.ok(build({}).nodes.some(n=>n.location.kind==='space'));
});
test('a collapsed three-stop route still addresses the original three material ports',()=>{
  const model=build({collapse:true});
  for(const [location,from,to] of [[nauvis,3,1],[space,1,2],[fulgora,2,4]]){
    const found=networkFlowTarget(model,{flow:item,location:{...location}});
    assert.equal(networkFlowTarget(model,{flow:item,location:location},from),found);
    assert.equal(networkFlowTarget(model,{flow:item,location:location},to),found);
    const edge=model.edges.find(e=>e.id===found);
    assert.equal(edge?.kind,'collapsed');
    assert.deepEqual([edge.source,edge.target,edge.location],[`m:${from}`,`m:${to}`,location]);
  }
  assert.equal(networkFlowTarget(model,{flow:item,location:planet('unknown')}),undefined);
  assert.equal(networkFlowTarget(model,{flow:{Item:{...item.Item,quality:'normal'}},location:space}),undefined);
  const split=build({collapse:false});
  assert.deepEqual(split.nodes.find(n=>n.id===networkFlowTarget(split,{flow:item,location:space}))?.location,space);
});
test('list and graph share row location slices without filtering the far cargo port',()=>{
  const all=entries,ids=[1,2,4];
  assert.equal(visibleRows(all,null),all);
  const touching=visibleRows(all,ids,space);
  assert.deepEqual(touching.map(row=>row.id),[1,2]);
  const port=build({locationFilter:space,visibleIds:ids});
  assert.deepEqual(port.nodes.flatMap(n=>n.entries),touching);
  assert.ok(networkFlowTarget(port,{flow:item,location:space}));
  const filtered=visibleRows(all,ids,nauvis);
  assert.deepEqual(filtered.map(row=>row.id),[1]);
  const shown=build({locationFilter:nauvis,visibleIds:ids});
  assert.deepEqual(shown.nodes.flatMap(n=>n.entries),filtered);
  assert.ok(networkFlowTarget(shown,{flow:item,location:space}));
  assert.equal(networkFlowTarget(shown,{flow:item,location:fulgora}),undefined);
});
test('a located electricity target keeps its material edge in the primary layout only there',()=>{
  const electricity=location=>[{location,flow:'Electricity',amount:1}];
  const model=build({index:new Map([[3,electricity(nauvis)],[4,electricity(fulgora)]]),
    targets:[{location:nauvis,flow:'Electricity'}]});
  assert.equal(model.edges.find(edge=>edge.source==='m:3')?.utility,false);
  assert.equal(model.edges.find(edge=>edge.source==='m:4')?.utility,true);
});
test('a paid source replaces the implicit source only on its own planet',()=>{
  const supplies=[nauvis,fulgora].map(location=>({location,flow:item}));
  const model=build({
    entries:[local(3,nauvis),local(4,fulgora)],
    index:new Map([[3,[flow(nauvis,-1)]],[4,[flow(fulgora,-1)]]]),
    externalInputs:[{...supplies[0],id:9,penalty:5}],implicitInputs:supplies,
    report:{supplies:[{resource:supplies[0],amount:5,cost:25},{resource:supplies[1],amount:7,cost:0}]},
  });
  const sources=model.nodes.filter(n=>n.kind==='external');
  assert.equal(sources.length,2);
  assert.deepEqual(sources.find(n=>n.external?.id===9)?.location,nauvis);
  assert.deepEqual(sources.find(n=>n.implicit)?.location,fulgora);
  assert.deepEqual(model.edges.filter(e=>e.kind==='external').map(e=>e.label).sort(),['5/s','7/s']);
});
test('space targets and actual local space production/consumption are preserved',()=>{
  const shown=build({entries:[...entries,local(5,space),local(6,space)],
    solutions:new Map([...loads,[5,{amount:4}],[6,{amount:2}]]),
    index:new Map([...index,[5,[flow(space,1)]],[6,[flow(space,-1)]]]),targets:[{location:space,flow:item}]});
  assert.ok(shown.nodes.some(n=>n.target&&n.location.kind==='space'));
  assert.deepEqual(shown.edges.filter(e=>e.source==='m:5'||e.target==='m:6').map(e=>e.label).sort(),['2/s','4/s']);
  const targetOnly=build({targets:[{location:space,flow:item}]});
  assert.ok(targetOnly.nodes.some(n=>n.target&&n.location.kind==='space'));
});
test('filtering and disabled mechanisms keep only the requested routes',()=>{
  const shown=build({visibleIds:[1],solved:false});
  assert.equal(shown.nodes.filter(n=>n.kind==='mechanic').length,1);
  assert.match(shown.edges.find(e=>typeof e.flow==='object').label,/单位 1\/s/);
  const empty=build({visibleIds:[]});assert.deepEqual(empty.nodes,[]);assert.deepEqual(empty.edges,[]);
  const disabled=build({entries:entries.map(e=>({...e,enabled:e.id!==1})),onlyEnabled:true});
  assert.ok(!disabled.nodes.some(n=>n.id==='m:1'));
  assert.ok(networkFlowTarget(disabled,{flow:item,location:space},2));
});
