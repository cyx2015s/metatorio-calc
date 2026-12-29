import test from 'node:test';
import assert from 'node:assert/strict';
import { existingSelections, mechanicPrimary, mechanicUnit, suggestionSelection } from '../src/lib/mechanics/presentation.ts';
import { indexProcesses, processKey, processLabel } from '../src/lib/mechanics/processes.ts';
import { lookupName, flowName, mechanicPrototype } from '../src/lib/display-labels.ts';

const names = new Map(Object.entries({
  'item/iron-plate': '铁板', 'entity/drill': '采矿机', 'item/module': '插件',
  'quality/rare': '稀有', 'fluid/steam': '蒸汽', 'fuel-category/chemical': '化学燃料',
  'item/chemical': '同名物品', 'airborne-pollutant/pollution': '污染',
  'space-location/nauvis': '新地星', 'planet/nauvis': '星球专用名',
}));
const localize = (kind, name) => lookupName(names, kind, name);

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
  assert.equal(mechanicUnit('process'), '台');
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
  assert.equal(modes.size, 4);
  const row = {type:'process',process:key,machine};
  const changed = {...row, machine:{...machine,quality:'normal'}};
  const captions = keys.map(process => mechanicPrimary({...row,process},modes).mode);
  assert.equal(new Set(captions).size, keys.length);
  for (const [i,caption] of captions.entries()) {
    assert.match(caption, /^循环 · 海面 · /);
    assert.ok(caption.endsWith(' · ' + keys[i].id));
  }
  assert.match(mechanicPrimary(row,new Map()).mode, /不可用.*a\/b\/c@7/);
  assert.match(mechanicPrimary(changed,modes).mode, /不匹配.*a\/b\/c@7/);
  for (const process of keys) assert.equal(modes.get(processKey(process)).process.id,process.id);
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
  assert.deepEqual([...aliases.values()].map(o => o.caption), ['press · press · press @1','press · press · pump @1']);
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
