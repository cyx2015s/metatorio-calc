import {routes} from './route-fixture.cjs';
import { unpricedSources } from '../src/lib/mechanics/sources.ts';
import test from 'node:test';
import assert from 'node:assert/strict';
import {cargoPartner, chooseLocation, environments, initialLocations, selectableSites, tableSites} from '../src/lib/mechanics/locations.ts';
import {mergeDocument} from '../src/lib/runtime/snapshot.ts';
import {buildNetwork} from '../src/lib/mechanics/network.ts';
import {mechanicPrimary,mechanicUnit} from '../src/lib/mechanics/presentation.ts';

const planet=name=>({kind:'planet',name}), space={kind:'space'};

test('input location overrides cannot redirect a filtered target, activity or cargo', () => {
  const fulgora = planet('fulgora'), nauvis = planet('nauvis');
  const defaults = initialLocations(environments({entries: [fulgora, nauvis]}));
  assert.equal(defaults.entries, undefined);
  const filtered = chooseLocation(defaults, {filter: planet('fulgora')});
  const split = chooseLocation(filtered, {inputs: space});
  assert.deepEqual(split.inputs, space);
  assert.deepEqual(split.entries, fulgora);
  assert.deepEqual(split.filter, fulgora);
  const all = chooseLocation(split, {filter: undefined});
  assert.equal(all.filter, undefined);
  const local = chooseLocation(split,{filter:null});
  assert.equal(local.filter,null);
  assert.equal(local.entries,undefined);
  assert.deepEqual(all.entries, fulgora);
  assert.deepEqual(all.inputs, space);
  const moved = chooseLocation(split, {entries: nauvis});
  assert.deepEqual(moved.entries, nauvis);
  assert.deepEqual(moved.inputs, space, 'switching entry sites preserves an explicit supply override');
  assert.equal(moved.filter, undefined, 'an explicit move must not leave the destination hidden');
  assert.deepEqual(chooseLocation(split, {filter: space}).entries, space);
  assert.equal(defaults.filter, undefined);
});

test('only catalog planets can be landed on, both planets and space locations can be orbited', () => {
  const catalog = {entries: [planet('fulgora'), {kind:'recipe', name:'nauvis'}, planet('fulgora'), {kind:'space-location',name:'edge'}]};
  const choice = initialLocations(environments(catalog));
  assert.deepEqual(choice.choices, [planet('fulgora'), space, {...space,orbit:'fulgora'}, {...space,orbit:'edge'}]);
  assert.equal(choice.entries, undefined);
  assert.equal(chooseLocation(choice, {filter: planet('nauvis')}), choice);
  assert.equal(chooseLocation(choice, {entries: planet('nauvis')}), choice);
  assert.equal(chooseLocation(choice, {inputs: planet('nauvis')}), choice);
  assert.equal(chooseLocation(choice, {inputs: planet('edge')}), choice);
  assert.equal(chooseLocation(choice, {inputs: {...space,orbit:'nauvis'}}), choice);
  assert.equal(initialLocations(environments(null)).entries, undefined);
});

const item={Item:{id:'iron',quality:'normal'}};
const local=(id,location)=>({id,enabled:true,location,mechanic:{type:'recipe',fuel:null,modules:{modules:[],beacons:[]},recipe:{id:'iron',quality:'normal'},machine:{id:'furnace',quality:'normal'}}});
const universe = {
  id:7, discover_sites:true, settings:{planet:null,surface:null}, name:'宇宙', strict_source:true, strict_sink:false,
  mechanics:[local(1,planet('nauvis')),local(2,planet('fulgora')),
    {id:3,enabled:true,location:planet('nauvis'),mechanic:{type:'process',process:routes[0].process,peer:space,item:item.Item}}],
  external_inputs:[],
  targets:[{id:4, location:space, flow:item, amount:1}],
  target_expressions:[{id:5, constant:0, terms:[{id:6, location:planet('fulgora'), flow:item, coefficient:1}]}],
};
const publish = table => mergeDocument(null, null, {revision:0,
  update:{kind:'full', document:{projects:[{id:1, scopes:[table]}]}},
});
const source=extra=>({entries:universe.mechanics,index:new Map(),visibleIds:null,solutions:new Map(),solved:false,targets:[],externalInputs:[],implicitInputs:[],localize:(_k,n)=>n,timeScale:'seconds',mergeRecipes:true,collapse:false,showUtilities:true,onlyEnabled:false,...extra});

test('the editor publishes sites and cargo directly without a second table',()=>{
  const before=structuredClone(universe),view=publish(universe).projects[0].scopes[0];
  assert.equal(view, universe);
  const cargo = view.mechanics[2];
  assert.deepEqual(cargo.mechanic,{type:'process',process:routes[0].process,peer:space,item:item.Item});
  assert.deepEqual(cargo.location,planet('nauvis'));
  assert.equal('transport' in cargo,false);
  assert.deepEqual(view.targets[0].location,space);
  assert.deepEqual(view.target_expressions[0].terms[0].location,planet('fulgora'));
  assert.deepEqual(universe,before);
});

test('both cargo directions retain type and quality without acquiring a local launch role',()=>{
  const ref={id:'ore',quality:'legendary'},location=planet('fulgora');
  for (const {process} of routes) {
    const row={id:2,enabled:true,location,mechanic:{type:'process',process,peer:space,item:ref}};
    const view=publish({...universe,mechanics:[row]}).projects[0].scopes[0].mechanics[0];
    assert.deepEqual(view,{id:2,enabled:true,location,mechanic:{type:'process',process,peer:space,item:ref}});
    assert.equal(view,row);
    assert.equal(mechanicPrimary(view.mechanic).quality,'legendary');
    assert.equal(mechanicUnit(view.mechanic),'系数');
  }
  const launch={type:'item-launch',item:ref};
  const local=publish({...universe,mechanics:[{id:2,enabled:true,location,mechanic:launch}]})
    .projects[0].scopes[0].mechanics[0];
  assert.equal(local.mechanic,launch);
  assert.equal(mechanicUnit(local.mechanic),'系数');
  assert.equal(mechanicUnit({type:'recipe'}),'台');
});

test('located external inputs preserve location and replace only matching implicit network sources',()=>{
  const flow={location:planet('nauvis'),flow:item};
  const table=publish({...universe,external_inputs:[{id:88,...flow,penalty:9}],
    targets:[...universe.targets,{id:8,...flow,amount:2}]}).projects[0].scopes[0];
  const model=buildNetwork(source({targets:table.targets,externalInputs:table.external_inputs,
    implicitInputs:unpricedSources([flow,{location:space,flow:item}],table.external_inputs)}));
  const inputs=model.nodes.filter(n=>n.kind==='external');
  assert.equal(inputs.length,2);
  assert.equal(inputs.find(n=>n.location.kind==='planet').implicit,false);
  assert.equal(inputs.find(n=>n.location.kind==='space').implicit,true);
  assert.equal(inputs.find(n=>n.location.kind==='planet').external.penalty,9);
  assert.ok(model.nodes.filter(n=>n.location?.kind==='planet').every(n=>n.search.includes(n.location.name)));
});
test('same recipe on different planets never merges and equal items never share a flow node',()=>{
  const model=buildNetwork(source({index:new Map([[1,[{location:planet('nauvis'),flow:item,amount:1}]],[2,[{location:planet('fulgora'),flow:item,amount:-1}]]])}));
  assert.equal(model.nodes.filter(n=>n.kind==='mechanic').length,3);
  assert.equal(model.nodes.filter(n=>n.kind==='flow').length,2);
  assert.equal(new Set(model.nodes.filter(n=>n.kind==='flow').map(n=>n.id)).size,2);
});

test('named sites and cargo-only platforms survive a fresh selection, partitioning both machines and prices',()=>{
  const near={...planet('a:b'),site:'港'}, far={...near,site:'第二港'};
  const other={...planet('a'),site:'b:港'};
  const platform={...space,orbit:'a:b',site:'港'};
  const table=publish({...universe,mechanics:[
    local(1,near),local(2,far),local(3,other),
    {id:4,enabled:true,location:near,mechanic:{type:'process',process:routes[0].process,item:item.Item,peer:platform}},
  ],external_inputs:[{id:7,location:near,flow:item,penalty:2}],targets:[],target_expressions:[]})
    .projects[0].scopes[0];
  const defaults=initialLocations(environments({entries:[planet('a:b'),planet('a')]}));
  const choices=selectableSites(defaults,tableSites(structuredClone(table)));
  assert.deepEqual(choices.filter(p=>p.site),[near,far,other,platform]);
  assert.deepEqual(choices.filter(p=>cargoPartner(p,platform)),[planet('a:b'),near,far]);
  const picked=chooseLocation(defaults,{filter:{site:'港',name:'a:b',kind:'planet'}});
  const index=new Map(table.mechanics.map(row=>[row.id,[{location:row.location,flow:item,amount:-1}]]));
  index.get(4).push({location:platform,flow:item,amount:1});
  const implicitInputs=unpricedSources([near,far,other,platform].map(location=>({flow:item,location})),table.external_inputs);
  const graph=source({entries:table.mechanics,index,implicitInputs,externalInputs:table.external_inputs});
  const model=buildNetwork(graph);
  assert.equal(model.nodes.filter(n=>n.kind==='mechanic').length,4);
  const prices=model.nodes.filter(n=>n.kind==='external');
  assert.equal(prices.length,4);
  assert.deepEqual(prices.filter(n=>!n.implicit).map(n=>n.location),[near]);
  assert.deepEqual(buildNetwork({...graph,locationFilter:picked.filter}).nodes.flatMap(n=>n.entries.map(e=>e.id)),[1,4]);
});
test('transfer edges bridge its own source and space; targets and compatibility stay location scoped',()=>{
  const fluid=t=>({Fluid:{name:'water',temperature:t}});
  const index=new Map([[1,[{location:planet('nauvis'),flow:fluid([15,15]),amount:1}]],[2,[{location:planet('fulgora'),flow:fluid([15,100]),amount:-1}]],[3,[{location:planet('nauvis'),flow:item,amount:-1},{location:space,flow:item,amount:1}]]]);
  const model=buildNetwork(source({index,targets:universe.targets}));
  assert.equal(model.edges.filter(e=>e.kind==='compatibility').length,0);
  assert.deepEqual(model.nodes.filter(n=>n.target).map(n=>n.location),[space]);
  assert.equal(model.edges.filter(e=>e.source==='m:3'||e.target==='m:3').length,2);
});

test('scalar, single row and full replies retain precisely the unchanged universe rows', () => {
  const at = {location: space, flow: item};
  const table = {
    ...universe, external_inputs: [{id: 7, ...at, penalty: 4}],
    targets: [...universe.targets, {id: 8, ...at, amount: 2}],
    target_expressions: [{...universe.target_expressions[0], terms: [
      ...universe.target_expressions[0].terms, {id: 9, ...at, coefficient: 3},
    ]}],
  };
  let doc = publish(table);
  let revision = 0;
  const project = () => doc.projects[0].scopes[0];
  const accept = update => {
    const base = revision++;
    doc = mergeDocument(doc, base, {revision, update: {base, project: 1, ...update}});
    return project();
  };

  const before = project();
  const amount = accept({kind: 'scalar', scope: 7, cell: {kind: 'amount', id: 4, index: 0}, value: 42});
  assert.equal(amount.mechanics, before.mechanics);
  assert.equal(amount.external_inputs, before.external_inputs);
  assert.equal(amount.target_expressions, before.target_expressions);
  assert.equal(amount.targets[1], before.targets[1]);
  assert.equal(amount.targets[0].amount, 42);
  assert.equal(amount.targets[0].location, before.targets[0].location);
  assert.equal(before.targets[0].amount, 1);

  const term = accept({kind: 'scalar', scope: 7,
    cell: {kind: 'coefficient', id: 5, index: 0, term_index: 1, term: 9}, value: -2});
  assert.equal(term.targets, amount.targets);
  assert.equal(term.target_expressions[0].terms[0], amount.target_expressions[0].terms[0]);
  assert.equal(term.target_expressions[0].terms[1].coefficient, -2);
  assert.equal(term.target_expressions[0].terms[1].location, amount.target_expressions[0].terms[1].location);
  assert.equal(amount.target_expressions[0].terms[1].coefficient, 3);

  const moved = accept({kind: 'row', scope:7, index: 1, entry: local(2, space)});
  assert.notEqual(moved.mechanics, term.mechanics);
  assert.equal(moved.mechanics[0], term.mechanics[0]);
  assert.equal(moved.mechanics[2], term.mechanics[2]);
  assert.deepEqual(moved.mechanics[1].location, space);
  assert.deepEqual(term.mechanics[1].location, planet('fulgora'));
  assert.equal(moved.target_expressions, term.target_expressions);

  const full = structuredClone(doc);
  full.projects[0].scopes[0].external_inputs[0].penalty = 0;
  const after = accept({kind: 'full', document: full});
  assert.equal(after.mechanics, moved.mechanics);
  assert.equal(after.targets, moved.targets);
  assert.equal(after.external_inputs[0].penalty, 0);
  assert.equal(moved.external_inputs[0].penalty, 4);
  assert.equal(project(), after);

  const reopened = structuredClone(table);
  reopened.mechanics[2].mechanic.process = routes[1].process;
  assert.deepEqual(publish(reopened).projects[0].scopes[0].mechanics[2].mechanic.process, routes[1].process);
  assert.deepEqual(after.mechanics[2].mechanic.process, routes[0].process);
});
