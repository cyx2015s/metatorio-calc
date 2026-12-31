import test from 'node:test';
import assert from 'node:assert/strict';
import {routes} from './route-fixture.cjs';
import {linkedStation} from '../src/lib/mechanics/item-route.ts';
import { existingSelections, mechanicPlace, mechanicPrimary, mechanicUnit, suggestionView } from '../src/lib/mechanics/presentation.ts';
import { indexProcesses, processLabel } from '../src/lib/mechanics/processes.ts';
import { lookupName, flowName, mechanicPrototype } from '../src/lib/display-labels.ts';

const names = new Map(Object.entries({
  'item/iron-plate': '铁板', 'entity/drill': '采矿机', 'item/module': '插件',
  'quality/rare': '稀有', 'fluid/steam': '蒸汽', 'fuel-category/chemical': '化学燃料',
  'item/chemical': '同名物品', 'airborne-pollutant/pollution': '污染',
  'space-location/nauvis': '新地星', 'planet/nauvis': '星球专用名',
}));
const localize = (kind, name) => lookupName(names, kind, name);
const suggestionSelection = (candidate, processes) => suggestionView(candidate, processes, localize).selection;

test('suggestions identify the selected slot and quality, independently of the display name', () => {
  const hasSelection = (mechanic, choice) => existingSelections([{mechanic}], [choice]).has(choice.key);
  const rare = {id:'prototype', quality:'rare'};
  for (const [kind, field, catalog] of [
    ['recipe','recipe','recipe'],
    ['recipe','machine','machine'],
    ['mining','machine','mining-machine'],
    ['generator','machine','generator'],
    ['fusion-generator','machine','fusion-generator'],
    ['reactor','machine','reactor'],
    ['fusion-reactor','machine','fusion-reactor'],
    ['boiler','machine','boiler'],
    ['solar','machine','solar-panel'],
    ['solar','accumulator','accumulator'],
    ['plant','item','item'],
    ['item-fuel','item','item'],
    ['virtual-science','item','item'],
  ]) {
    const selected = suggestionSelection({preset:{kind, fields:[{select:{role:field, value:rare}}]}, name:'bundle'});
    assert.equal(selected.catalog, catalog);
    assert.equal(selected.name, rare.id);
    assert.equal(selected.quality, 'rare');
    const row = {type:kind, [field]:rare};
    assert.ok(hasSelection(row, selected));
    assert.ok(!hasSelection({...row, [field]:{...rare,quality:'normal'}}, selected));
    assert.ok(!hasSelection({...row, [field]:{...rare,id:'bundle'}}, selected));
  }
  for (const [kind, field] of [['mining','resource'], ['generator','fluid'], ['tile-dispose','tile']]) {
    const selected = suggestionSelection({preset:{kind, fields:[{select:{role:field, value:'one'}}]}, name:'alias'});
    assert.ok(hasSelection({type:kind, [field]:'one'}, selected));
    assert.ok(!hasSelection({type:kind, [field]:'alias'}, selected));
  }
  assert.equal(suggestionSelection({preset:{kind:'reactor', fields:[{'set-neighbours':0}]}, name:'reactor'}), undefined);
});

test('suggestions index a slot once per row, respecting role, position and machine vs recipe', () => {
  const shared = {id:'same',quality:'rare'};
  const select = (field, value, role = 'producer') => suggestionSelection({
    preset:{kind:'recipe',fields:[{select:{role:field,value}}]}, role, name:'example',
  });
  const recipe = select('recipe',shared);
  const consumer = select('recipe',shared,'consumer');
  const machine = select('machine',shared);
  const choices = [recipe, consumer, machine, undefined,
    ...Array.from({length:200}, (_,i) => select('recipe',{id:String(i),quality:'normal'}))];
  const space = {kind:'space'};
  const planet = {kind:'planet',name:'nauvis'};
  let reads = 0;
  const entries = [
    {location:space, mechanic:{type:'recipe', get recipe(){ reads++; return shared; }}},
    {location:planet, mechanic:{type:'recipe',machine:shared}},
  ];
  const inSpace = existingSelections(entries, choices, space);
  assert.ok(inSpace.has(recipe.key) && inSpace.has(consumer.key));
  assert.ok(!inSpace.has(machine.key));
  assert.deepEqual([...existingSelections(entries,choices,planet)], [machine.key]);
  assert.equal(reads, 1);
});

test('same item, distinct silo policies and temperature-sensitive fuel show the actual choices', () => {
  const view = (kind, ...fields) => suggestionView({name:'offer', preset:{kind, fields}}, undefined, localize);
  const item = {id:'satellite', quality:'rare'};
  const launch = mode => view('item-launch', {select:{role:'item', value:item}}, {'set-launch':mode});
  const fixed = launch({silo:'industrial-silo'}), weight = launch('weight'), slots = launch('slots');
  assert.match(fixed.details, /指定发射井 industrial-silo/);
  assert.match(weight.details, /按重量/);
  assert.match(slots.details, /按堆叠槽位/);
  const row = {type:'item-launch', item, launch:{silo:'industrial-silo'}};
  assert.deepEqual([...existingSelections([{mechanic:row}], [weight.selection, slots.selection, fixed.selection])],
    [fixed.selection.key]);

  const machine = {id:'heater',quality:'normal'};
  const boiler = fuel => view('boiler', {select:{role:'machine', value:machine}}, {'set-fuel':fuel});
  const explicit = boiler({kind:'fluid',fluid:'steam',temperature:225});
  const unpinned = boiler({kind:'fluid',fluid:'steam',temperature:null});
  const solid = boiler({kind:'item',item:{id:'coal',quality:'rare'}});
  const automatic = boiler(null);
  assert.match(explicit.details, /蒸汽.*225 ℃/);
  assert.match(unpinned.details, /蒸汽.*自动/);
  assert.match(solid.details, /coal.*稀有/);
  assert.match(automatic.details, /自动供燃料/);
  const choices = [explicit, unpinned, solid, automatic].map(v => v.selection);
  const stored = {type:'boiler',machine,fuel:{temperature:225, fluid:'steam',kind:'fluid'}};
  assert.deepEqual([...existingSelections([{mechanic:stored}], choices)], [explicit.selection.key]);
  assert.equal(existingSelections([{mechanic:{type:'boiler',machine}}], choices).size, 0);
});

test('loadout comparisons preserve ordered machine slots and per-group tower settings', () => {
  const a = {id:'module',quality:'rare'}, b = {id:'module',quality:'normal'};
  const tower = (share, amount) => ({beacon:{id:'beacon',quality:'rare'}, count:3, share, modules:[[a, amount]]});
  const config = {modules:[a, a, b], beacons:[tower(1.5, 4),tower(2, 1)]};
  const recipe = {id:'iron-plate', quality:'rare'};
  const view = suggestionView({preset:{kind:'recipe',fields:[
    {select:{role:'recipe',value:recipe}}, {module:{'replace-config':{config}}},
  ]}}, undefined, localize);
  assert.match(view.details, /机器插件.*稀有.*×2.*normal/);
  assert.match(view.details, /第 1 组.*×3.*共享 1.5.*×4.*第 2 组.*共享 2.*×1/);
  const has = modules => existingSelections([{mechanic:{type:'recipe', recipe, modules}}],
    [view.selection]).has(view.selection.key);
  assert.ok(has(structuredClone(config)));
  for (const change of [
    c => c.modules.reverse(),
    c => c.beacons.reverse(),
    c => c.beacons[0].share++,
    c => c.beacons[1].count++,
    c => c.beacons[1].modules[0][1]++,
    c => c.beacons[0].beacon.quality = 'normal',
  ]) {
    const other = structuredClone(config);
    change(other);
    assert.ok(!has(other));
  }
});

test('ordered changes stay visible without guessing the outcome of a World transaction', () => {
  const recipe = {id:'iron-plate', quality:'rare'};
  const fields = [
    {select:{role:'recipe',value:recipe}},
    {'set-fuel':{kind:'fluid',fluid:'steam',temperature:null}},
    {'set-temperature':{fuel:165}},
    {module:{'set-module-slot':{slot:2,module:{id:'module',quality:'rare'}}}},
    {module:{'set-module-slot':{slot:1,module:null}}},
    {'set-fuel':null},
  ];
  const view = suggestionView({preset:{kind:'recipe', fields}}, undefined, localize);
  assert.match(view.details, /蒸汽.*燃料温度 165 ℃.*第 3 槽装入.*稀有.*移除机器第 2 槽.*自动供燃料/);
  assert.equal(view.selection.complete, false);
  const boiler = suggestionView({preset:{kind:'boiler',fields:[
    {select:{role:'machine',value:recipe}}, {inherit:'fluid'},
  ]}}, undefined, localize);
  assert.match(boiler.details, /流体 继承设备默认/);
  assert.equal(boiler.selection.complete, false);
});

test('namespace lookup respects exact names, equivalent aliases and absent translations', () => {
  assert.equal(localize('mining-machine','drill'), '采矿机');
  assert.equal(localize('module','module'), '插件');
  assert.equal(localize('planet','nauvis'), '星球专用名');
  assert.equal(localize('space-location','nauvis'), '新地星');
  assert.equal(lookupName(new Map([['planet/nauvis','新地星']]),'space-location','nauvis'), '新地星');
  assert.equal(localize('fuel-category','chemical'), '化学燃料');
  assert.equal(localize('module-category','chemical'), 'chemical');
  assert.equal(localize('quality','iron-plate'), 'iron-plate');
  assert.equal(lookupName(new Map([['item/empty','']]),'item','empty'), 'empty');
  assert.equal(localize('item','unknown'), 'unknown');
});

for (const [flow, expected] of [
  ['Electricity','电力'], ['Heat','热量'], ['RocketSlotCapacity','火箭运力（槽位）'],
  [{Item:{id:'iron-plate',quality:'rare'}},'铁板'],
  [{Entity:{id:'drill',quality:'normal'}},'采矿机'],
  [{VirtualScience:'iron-plate'},'虚拟科研（铁板）'],
  [{Fluid:{name:'steam',temperature:[165,500]}},'蒸汽'],
  [{Pollution:{name:'pollution'}},'污染（污染）'],
  [{Custom:{name:'iron-plate'}},'iron-plate'],
  [{ItemFuel:{category:['chemical']}},'物品燃料'],
  [{ItemFuelSupply:{category:[]}},'物品燃料供给'],
  [{FluidFuel:{filter:'steam'}},'流体燃料'],
  [{FluidHeat:{filter:'steam'}},'流体热量'],
]) test(`human flow name: ${JSON.stringify(flow)}`, () => assert.equal(flowName(flow, localize), expected));

test('synthetic icon labels are Chinese without changing prototype IDs', () => {
  assert.equal(localize('flow','Electricity'),'电力');
  assert.equal(localize('flow','FluidHeat'),'流体热量');
  assert.equal(localize('item','Electricity'),'Electricity');
});

test('headings keep the machine prototype for complete processes, including those with tile roles', () => {
  for (const [mechanic, kind, name] of [
    [{type:'solar',machine:{id:'panel'}},'entity','panel'],
    [{type:'process',process:{provider:'custom',id:'water',revision:1},machine:{id:'pump'}},'entity','pump'],
    [{type:'mining',resource:'ore'},'resource','ore'],
    [{type:'plant',item:{id:'seed'}},'item','seed'],
    [{type:'recipe',recipe:{id:'plate'}},'recipe','plate'],
    [{type:'virtual-science',item:{id:'science'}},'item','science'],
  ]) assert.deepEqual(mechanicPrototype(mechanic), {kind,name});
});

test('disposal uses the item identity even when a destruction tile is configured', () => {
  const mechanic = { type: 'tile-dispose', item: { id: 'spoilage', quality: 'epic' }, tile: 'lava' };
  assert.deepEqual(mechanicPrimary(mechanic), { role: 'item', kind: 'item', prototypeKind: 'item', name: 'spoilage', quality: 'epic' });
  assert.deepEqual(mechanicPrototype(mechanic), { kind: 'item', name: 'spoilage' });
});

test('scripted operating modes on the same device have distinct selections', () => {
  const mode = { provider:'screen', id:'fast', revision:1 };
  const machine = { id:'chest', quality:'rare' };
  const row = { type:'process', process:mode, machine };
  assert.equal(mechanicPrimary(row).mode, 'screen/fast@1');
  assert.equal(mechanicUnit(row), '台');
  const select = process => {
    const modes = indexProcesses([{process,machine,title:'筛选',tile:null}], localize);
    const selection = suggestionSelection({preset:{kind:'process',fields:[{select:{role:'process',value:process}}]}}, modes);
    assert.equal(selection.catalog, 'entity');
    assert.equal(selection.quality, 'rare');
    return selection;
  };
  const fast = select(mode);
  const all = [fast, select({...mode,id:'slow'}), select({...mode,revision:2}), select({...mode,provider:'other'})];
  assert.deepEqual([...existingSelections([{mechanic:row}], all)], [fast.key]);
  assert.equal(suggestionSelection({preset:{kind:'process',fields:[{select:{role:'machine',value:machine}}]}}), undefined);
});

test('a route recommendation keeps the selected product, station and quality together', () => {
  const catalog = indexProcesses(routes, localize);
  const process = routes[0].process, item = {id:'iron-plate', quality:'rare'};
  const host = {kind:'planet',name:'nauvis'}, peer = {kind:'space',orbit:'nauvis',site:'a/b'};
  const preset = {kind:'process',fields:[{select:{role:'process',value:process}},{select:{role:'item',value:item}}]};
  const incoming = {role:'producer', matched_end:'peer', preset:{...preset,fields:[...preset.fields,{'set-peer':peer}]}};
  const home = {kind:'planet',name:'fulgora'};
  const missing = suggestionView(incoming, catalog, localize, {requested:peer,ambient:home});
  assert.ok(missing.issue);
  const links = [{ground:host,platform:peer}];
  const chosen = suggestionView(incoming, catalog, localize, {requested:peer,ambient:home,linked:linkedStation(peer,links)});
  assert.deepEqual(chosen.location,host);
  const mechanic = {type:'process',process,item,peer};
  assert.deepEqual(chosen.preset, incoming.preset);
  assert.equal(chosen.issue, undefined);
  assert.equal(chosen.selection.quality, item.quality);
  const match = entry => existingSelections([entry], [chosen.selection], host).has(chosen.selection.key);
  assert.ok(match({mechanic}), 'a row inherited from the same planet matches');
  assert.ok(!match({mechanic:{...mechanic,item:{...item,quality:'normal'}}}));
  assert.ok(!match({mechanic:{...mechanic,peer:{...peer,site:'b'}}}));
  assert.ok(!match({mechanic,location:{...host,site:'a/b'}}));
  links.push({ground:host,platform:{...peer,site:'b'}});
  // A fixed output can more than offset the shipment at its input.
  // Lock the requested ground, even when its net balance is positive.
  const request = {role:'producer',matched_end:'host',host,preset};
  const where = {requested:host,linked:linkedStation(host,links)};
  const ambiguous = suggestionView(request,catalog,localize,where);
  assert.equal(ambiguous.locked,'host');
  assert.ok(ambiguous.issue);
  const outgoing = suggestionView(request,catalog,localize,{...where,edited:{location:host,peer}});
  assert.deepEqual(outgoing.preset,chosen.preset);
  assert.equal(outgoing.selection.key,chosen.selection.key);
});

test('a fixed route on one custom site displays both inventory dimensions in provider order', () => {
  const axis = {namespace:'test/routes',id:'port',revision:2};
  const site = {kind:'custom',id:{...axis,id:'depot'}};
  const [mode] = routes;
  const catalog = indexProcesses([{...mode,route:{...mode.route,fixed:{host:site,peer:site},
    input:{end:'peer',dimensions:[{axis,member:'arrival'}]},output:{end:'host',dimensions:[{axis,member:'delivered'}]},
  }}], localize);
  const mechanic = {type:'process',process:mode.process,peer:site,item:{id:'ore',quality:'rare'}};
  assert.match(mechanicPlace(mechanic,site,localize,catalog), /arrival.*→.*delivered/);
});

test('process identity uses the opaque key and physical machine, even when both human labels collide', () => {
  const key = { provider: 'a/b', id: 'c', revision: 7 };
  const alias = { provider: 'a', id: 'b/c', revision: 7 };
  const large = { ...key, id: '{"serial":9007199254740993}' };
  const small = { ...key, id: '{"serial":9007199254740992}' };
  assert.equal(processLabel(key), processLabel(alias));
  const machine = {id:'device', quality:'rare'};
  const keys = [key, alias, large, small];
  const modes = indexProcesses(keys.map(process => ({process, machine, title:'循环', tile:'sea'})),
    (kind, name) => kind === 'tile' && name === 'sea' ? '海面' : name);
  assert.equal(modes.entries.length, 4);
  const row = {type:'process',process:key,machine};
  const changed = {...row, machine:{...machine,quality:'normal'}};
  const captions = keys.map(process => mechanicPrimary({...row,process},modes).mode);
  assert.equal(new Set(captions).size, keys.length);
  for (const [i,caption] of captions.entries()) {
    assert.match(caption, /^循环 · 海面 · /);
    assert.ok(caption.endsWith(' · ' + keys[i].id));
  }
  assert.match(mechanicPrimary(row,indexProcesses([],localize)).mode, /不可用.*a\/b\/c@7/);
  assert.match(mechanicPrimary(changed,modes).mode, /不匹配.*a\/b\/c@7/);
  for (const process of keys) assert.equal(modes.lookup(process).process.id,process.id);
  const choices = keys.map(process => suggestionSelection({preset:{kind:'process',fields:[{select:{role:'process',value:process}}]}}, modes));
  assert.deepEqual(choices.map(choice => choice.mode),captions);
  assert.deepEqual([...existingSelections([{mechanic:row}], choices)], [choices[0].key]);
  assert.deepEqual([...existingSelections([{mechanic:changed}], choices)], []);
});

test('process captions distinguish sources and revisions without truncating names or exposing unrelated keys', () => {
  const machine = {id:'press/press',quality:'normal'};
  const mode = (provider, revision = 1, equipment = machine) => ({
    title:'press · press', machine:equipment, tile:null, process:{provider,revision,id:'stamp'},
  });
  const options = [mode('press'), mode('press/press'), mode('press',2),
    mode('other',1,{...machine,quality:'rare'}), mode('pump',1,{...machine,id:'pump'})];
  const captions = rows => {
    const modes = indexProcesses(rows, localize);
    return options.map(({process,machine}) => {
      const primary = mechanicPrimary({type:'process',process,machine},modes);
      assert.equal(primary.name,machine.id);
      return primary.mode;
    });
  };
  assert.deepEqual(captions(options), [
    'press · press · press @1', 'press · press · press/press @1', 'press · press · press @2',
    'press · press', 'press · press',
  ]);
  assert.deepEqual(captions([...options].reverse()), captions(options));
  // Distinct equipment names can themselves have the same translation.
  const aliases = indexProcesses([options[0],options[4]], () => '同名');
  assert.deepEqual(aliases.entries.map(o => o.caption), ['press · press · press @1','press · press · pump @1']);
});

test('a device with different operating settings is not the suggested configuration', () => {
  const machine = {id:'chamber', quality:'normal'};
  function has(m, ...extra) {
    const choice = suggestionSelection({preset:{kind:m.type, fields:[...extra, {select:{role:'machine',value:machine}}]}});
    return existingSelections([{mechanic:{machine, ...m}}], [choice]).has(choice.key);
  }
  const fusion = neighbours => ({type:'fusion-reactor', neighbours});
  for (const n of [null,0,3,4]) {
    assert.equal(has(fusion(n), {'set-neighbours':4}), n === 4);
    assert.equal(has(fusion(n), {'set-neighbours':null}), n === null);
  }
  assert.equal(has({type:'fusion-reactor'}, {'set-neighbours':null}), false);
  const row = {type:'boiler',fluid:'water',input:15,output:165};
  const values = [{select:{role:'fluid',value:'water'}},{'set-temperature':{output:165}},{'set-temperature':{input:15}}];
  assert(has(row, ...values));
  for (const change of [{fluid:'steam'}, {input:null}, {output:500}]) {
    assert(!has({...row, ...change}, ...values));
  }
  assert(!has({...row, modules:{modules:[],beacons:[]}}, {module:{'clear-modules':null}}));
});
