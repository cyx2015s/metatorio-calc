import test from 'node:test';
import assert from 'node:assert/strict';
import { PRODUCTION_FORMS } from '../src/lib/runtime/bindings.ts';
import { controls, selected, machineKind, mechanicUnit, mechKindGroups, isCargoKind } from '../src/lib/mechanics/editor.ts';
import { mechanicPrimary } from '../src/lib/mechanics/presentation.ts';
import { acceptsQuality, catalogLabels, deviceCatalogs, prototypeGroup } from '../src/lib/catalog.ts';
import { accessibleKindFor } from '../src/lib/runtime/types.ts';
import { CatalogNameIndex } from '../src/lib/runtime/catalog-names.ts';
import { productionGroup } from '../src/lib/mechanics/located.ts';
import { indexProcesses } from '../src/lib/mechanics/processes.ts';
import { processMenu } from '../src/lib/mechanics/process-picker.ts';
import { buildNetwork } from '../src/lib/mechanics/network.ts';

const rated = (id, quality = 'normal') => ({ id, quality });
const installed = (values = {}) => ({controls: {fluid: false, input: false, output: false, heat: null, fuel: null, ...values}});
const roles = fields => fields.pickers.map(p => p.role);

test('primary icons, picker slots and new row menus share the generated registry', () => {
  const menu = mechKindGroups.flatMap(group => group.items.map(c => c.kind));
  for (const form of PRODUCTION_FORMS) {
    const row = {type: form.kind};
    assert.equal(isCargoKind(row.type), form.cargo);
    assert.equal(menu.filter(kind => kind === row.type).length, 1);
    assert.equal(form.required_selection, form.cargo ? 'item' : row.type === 'process' ? 'process' : null);
    if (form.required_selection) assert.equal(form.selectors[0].role, form.required_selection);
    const entry = mechKindGroups.flatMap(g => g.items).find(i => i.kind === row.type);
    assert.equal(entry, form, 'both menus must use the complete Rust form, including shipments');
    assert.ok(entry.selectors[0]);
    assert.equal(controls(row, null, false).pickers.length, 0);
    for (const selector of form.selectors) {
      if (selector.role === 'process') {
        row.machine = rated('fixed');
        row.process = {provider: 'peer', id: 'flow', revision: 1};
      } else {
        row[selector.role] = selector.graded ? rated(selector.role) : '';
      }
      if (selector.role === 'machine') assert.equal(machineKind(row.type), selector.catalog);
      assert.notEqual(selected(row, selector.role), undefined);
    }
    assert.deepEqual(roles(controls(row, null, false)), form.selectors.map(p => p.role));
    assert.equal(mechanicPrimary(row).role, form.selectors[0].role);
    if (form.cargo) {
      assert.equal(mechanicUnit(row.type), '件/s');
      assert.deepEqual(roles(controls(row, null, false)), ['item']);
    }
  }
});

test('automatic and explicit role values remain distinct from a missing slot', () => {
  const m = {type: 'reactor', machine: rated('core')};
  const solid = installed({fuel:'item'});
  const sparse = controls(m, solid, false);
  assert.equal(sparse.acceptsFuel, false);
  assert.equal(sparse.neighbours, false);
  assert.equal(sparse.settings, false);
  for (const neighbours of [null, 0, 2]) {
    const c = controls({...m, neighbours, fuel:null}, solid, false);
    assert(c.acceptsFuel && c.neighbours && c.settings);
  }
  const retained = controls({...m, fuel:{kind:'item', item:rated('coal')}}, installed(), false);
  assert(!retained.acceptsFuel && retained.settings, 'must still offer to clear incompatible old fuel');
});

test('working inlet, heat, output and matching fluid fuel are independent', () => {
  const boiler = {type:'boiler', machine:rated('kettle'), fluid:'water', input:null, output:null, heat:null,
    fuel:{kind:'fluid', fluid:'oil', temperature:0}};
  const heat = controls(boiler, installed({fluid:true, input:true, heat:375}), false);
  assert.deepEqual(roles(heat), ['machine','fluid']);
  assert(heat.input && !heat.output && heat.heat === 375 && !heat.fuelTemperature);
  for (const fluid of ['oil', 'other']) {
    const fired = controls(boiler, {...installed({fluid:true,input:true,output:true,fuel:'fluid'}),
      fuel_fluid_filter:fluid}, false);
    assert(fired.acceptsFuel && fired.output && fired.heat === null);
    assert.equal(fired.fuelTemperature, fluid === 'oil');
  }
  const wheel = {type:'generator',machine:rated('wheel'),fluid:'obsolete',input:null};
  // An absent fluid inlet alone cannot imply a particular energy source.
  assert.equal(controls(wheel, installed(), false).convertedFuel, false);
  const burner = controls(wheel, installed({converted_fuel:true}), false);
  assert.equal(burner.convertedFuel, true);
  assert.deepEqual(roles(burner), ['machine']);
  assert(!burner.fluid && !burner.input);
  const draft = controls(wheel, null, false);
  assert(draft.fluid && draft.input);
});

test('an atomic provider choice never exposes a free machine picker', () => {
  const machine = rated('turbine','rare');
  const m = {type:'process', machine, process:{provider:'peer',id:'custom',revision:2}};
  assert.equal(selected(m,'process'), machine);
  assert.deepEqual(roles(controls(m,null,false)), ['process']);
  assert.equal(mechanicUnit(m.type),'台');
});

test('continuous daylight changes the storage requirement, not the editable role', () => {
  for (const accumulator of [rated('reserve','rare'), rated('')]) {
    const solar = {type:'solar',machine:rated('panel'),accumulator};
    for (const continuous of [false,true]) {
      const fields = controls(solar,null,continuous);
      assert.deepEqual(roles(fields),['machine','accumulator']);
      assert.equal(fields.accumulator,continuous ? 'unused' : 'storage');
      assert.equal(selected(solar,'accumulator'),accumulator);
    }
  }
});

test('a primary machine is displayed once, and a secondary machine is still named', () => {
  const entries = [{id:1, enabled:true, mechanic:{type:'generator', machine:rated('engine'),fluid:'steam'}},
    {id:2, enabled:true, mechanic:{type:'recipe',recipe:rated('smelt'),machine:rated('furnace')}}];
  const graph = buildNetwork({entries,index:new Map(),visibleIds:null,solutions:new Map(),solved:false,
    externalInputs:[],targets:[],implicitInputs:[],localize:(_kind,name)=>name});
  const labels = graph.nodes.map(n => n.label.split('\n'));
  for (const text of ['engine','smelt','furnace']) assert.equal(labels.flat().filter(s => s === text).length, 1);
});

test('device selectors share their prototype namespace, accessibility, quality and caption', () => {
  for (const {cargo, selectors} of PRODUCTION_FORMS) {
    for (const {catalog, label, role, picker, selects_work} of selectors) {
      if (cargo) assert.equal(role, 'item', 'cargo takes any item in the catalogue');
      const restricted = !cargo && ['machine','fluid','item','resource','tile','process'].includes(role);
      assert.deepEqual(picker, restricted ? {prototype:role} : null);
      assert.equal(selects_work, ['recipe','resource'].includes(role));
      assert.equal(acceptsQuality(catalog), !['fluid', 'resource', 'tile'].includes(role));
      if (role !== 'machine') continue;
      assert(deviceCatalogs.has(catalog));
      assert.equal(prototypeGroup(catalog), 'entity');
      assert.equal(accessibleKindFor(catalog), 'entity');
      assert.equal(catalogLabels[catalog], label);
    }
  }
});

test('merged recipes have opaque site, recipe and machine names in both views', () => {
  const work = (id, recipe, machine, planet = 'a') => ({
    id, location:{kind:'planet', name:planet}, mechanic:{recipe:rated(recipe),machine:rated(machine)}
  });
  const key = row => productionGroup(row, true);
  const a = work(1, 'x:y', 'z');
  assert.notEqual(key(a), key(work(2, 'x', 'y:z')));
  assert.notEqual(key(a), key(work(3, 'x:y', 'z', 'b')));
  const b = work(4, 'x:y', 'z');
  b.mechanic.recipe.quality = 'rare';
  assert.equal(key(a), key(b));
  assert.notEqual(productionGroup(a, false), productionGroup(b, false));
  delete b.mechanic.recipe;
  assert.notEqual(key(a), key(b));
});

test('script parameters are per source, distinct from equipment roles and never crossed', () => {
  const localize = (_, id) => id;
  const option = (revision, id, name, screen, quality) => ({
    title: '分拣', machine: rated('sorter', quality), tile: null,
    process: {provider: 'demo', revision, id},
    facets: [
      {key:'quality', label:'品质', value:name, text:'同名'},
      ...(screen ? [{key:'__proto__', label:'筛网', value:screen, text:screen}] : []),
    ],
  });
  const modes = [
    option(3, 'A', 'quick', undefined, 'normal'),
    option(3, 'B', 'slow', 'fine', 'rare'),
    option(3, 'C', 'slow', 'fine', 'rare'),
    option(4, 'A', 'v4', 'normal', 'rare'),
  ];
  const index = indexProcesses(modes, localize);
  const menu = {
    sources: [{provider:'demo',revision:3,rows:[0,1,2]}, {provider:'demo',revision:4,rows:[3]}],
    axes: [
      {source:null,key:'quality',label:'品质',catalog:'quality',choices:[
        {value:'normal',text:null,rows:[0]}, {value:'rare',text:null,rows:[1,2,3]}]},
      {source:0,key:'quality',label:'品质',catalog:null,choices:[
        {value:'quick',text:'同名',rows:[0]}, {value:'slow',text:'同名',rows:[1,2]}]},
      {source:0,key:'__proto__',label:'筛网',catalog:null,choices:[
        {value:'fine',text:'fine',rows:[1,2]}]},
    ],
  };
  const picker = processMenu(index, menu, localize);
  assert.deepEqual(picker.visible({}).map(f => f.label), ['来源', '品质']);
  const selected = picker.initial(modes[1]);
  const fields = picker.visible(selected);
  assert.deepEqual(fields.map(f => f.label), ['来源','品质','品质（quality）','筛网']);
  assert.equal(fields[2].choices.find(c=>c.id==='quick').text, '同名（quick）');
  assert.equal(selected[fields[1].id], 'rare');
  assert.equal(selected[fields[2].id], 'slow');
  assert.equal(selected[fields[3].id], 'fine');
  assert.deepEqual(picker.matching(selected, '').map(r=>r.option.process.id), ['B','C']);
  assert.deepEqual(picker.matching(selected, '').map(r => r.option.caption),
    ['分拣 · 品质 同名 · 筛网 fine · B', '分拣 · 品质 同名 · 筛网 fine · C']);
  assert.deepEqual(picker.matching({...selected, [fields[2].id]:'quick'}, ''), []);
  assert.deepEqual(picker.visible(picker.initial(modes[3])).map(f=>f.label), ['来源','品质']);
  assert.deepEqual(picker.matching({}, 'demo __proto__ v4').map(r=>r.option.process.revision), [4]);
});

test('material search follows each declared mode, including a shore fishery that never handles water', () => {
  const names = new CatalogNameIndex();
  names.sync({names:{'airborne-pollutant/mist':'酸[color=red]雾[/color]'},entries: [
    {kind:'tile',name:'lake',localized_name:'湖面',tile:{fluid:'brine'}},
    {kind:'quality',name:'rare',localized_name:'稀有'},
    {kind:'item',name:'mist',localized_name:'雾瓶'},
    {kind:'item',name:'catch',localized_name:'鲜鱼'},
    {kind:'item',name:'brine',localized_name:'盐晶'},
    {kind:'fluid',name:'brine',localized_name:'卤水'},
  ]});
  const localize = (kind, id) => names.localizedName(kind, id);
  const mode = (id, materials) => ({
    process:{provider:'coastal',revision:1,id},title:'收集',machine:rated('platform'),tile:'lake',...materials,
  });
  const modes = [
    mode('A',{items:[rated('catch'),rated('unlisted-bait','rare')]}),
    mode('B',{fluids:['brine']}),
    mode('C',{items:[rated('brine')],fluids:['unlisted-coolant']}),
    mode('D',{pollutants:['mist']}),
  ];
  const picker = processMenu(indexProcesses(modes,localize),{sources:[{provider:'coastal',revision:1,rows:[0,1,2,3]}],axes:[]},localize);
  const matches = query => picker.matching({},query).map(row => row.option.process.id);
  assert.deepEqual(picker.visible({}), [], 'material references are search terms, not selection axes');
  assert.deepEqual(matches('lake 湖面'), ['A','B','C','D']);
  assert.deepEqual(matches('鲜鱼 catch unlisted-bait'), ['A']);
  assert.deepEqual(matches('rare 稀有'), ['A']);
  assert.deepEqual(matches('mist 酸雾'), ['D']);
  assert.deepEqual(matches('雾瓶'), []);
  assert.deepEqual(matches('湖面 鲜鱼 卤水'), []);
  assert.deepEqual(matches('lake brine 卤水'), ['B']);
  assert.deepEqual(matches('brine 盐晶 unlisted-coolant'), ['C']);
  assert.deepEqual(matches('brine'), ['B','C']);
});

test('opening a process index does not eagerly localize material references', () => {
  const mode = {process:{provider:'demo',revision:1,id:'X'},title:'循环',machine:rated('press'),
    tile:null,items:[rated('ore','rare')],fluids:['coolant'],pollutants:['mist']};
  const index = indexProcesses([mode], () => { throw Error('unexpected material lookup'); });
  const picker = processMenu(index, {sources:[{provider:'demo',revision:1,rows:[0]}],axes:[]}, (kind, name) => name);
  assert.equal(picker.matching({},'ore coolant rare mist').length,1);
});

test('a fixed working fluid is displayed as inherited without updating the persisted reference', () => {
  const base = {type:'boiler', machine:rated('kettle'), fluid:'', input:null, output:null, heat:null, fuel:null};
  const working = {grades:[15,100.25], default_input:15, separate:90.5};
  const known = installed({fluid:true, input:true, fixed_fluid:'water', working});
  assert.deepEqual(controls(base, known, false).working, working);
  const inferred = controls(base, known, false);
  assert.equal(base.fluid, '');
  assert.equal(inferred.workingFluid, 'water');
  assert(inferred.inheritsFluid);
  assert.deepEqual(roles(inferred), ['machine','fluid']);
  const explicit = controls({...base,fluid:'steam'}, known, false);
  assert.equal(explicit.workingFluid, 'steam');
  assert(!explicit.inheritsFluid);
  assert.equal(controls(base, null, false).workingFluid, undefined);
});

test('a missing prototype does not turn a dedicated burner into a fluid port', () => {
  for (const type of ['reactor','fusion-reactor']) {
    const row = {type,machine:rated('missing'),neighbours:null,fuel:{kind:'fluid', fluid:'oil',temperature:80}};
    const config = controls(row, null, false);
    assert.equal(config.fuelTemperature, type === 'reactor');
    assert(config.settings, 'the old fuel can still be cleared');
    assert.equal(config.defaultNeighbours, 3);
  }
});

test('one provider can publish a sparse dimension unknown to the host, independent of machine and quality', () => {
  const choices = [null,'null','coast'].map((tile,i) => ({
    process:{provider:'survey',revision:2,id:String(i)},title:'采样',machine:rated('tool'),tile,
  }));
  const menu = {
    sources:[{provider:'survey',revision:2,rows:[0,1,2]}],
    axes:[
      {source:null, key:'tile', label:'地格', catalog:'tile', choices:[
        {value:null,text:'无地格',rows:[0]}, {value:'null',text:null,rows:[1]}, {value:'coast',text:null,rows:[2]}]},
      {source:0,key:'source',label:'取样口',catalog:null,choices:[
        {value:'bottom',text:'海床',rows:[0,2]}]},
    ],
  };
  const localize=(_,id)=>id;
  const picker=processMenu(indexProcesses(choices,localize),menu,localize);
  const [tile,water]=picker.visible({});
  assert.equal(water.label,'取样口');
  const ids=filters=>picker.matching(filters,'').map(row=>row.option.process.id);
  const selected=i=>picker.initial(choices[i]);
  assert.notEqual(selected(0)[tile.id],selected(1)[tile.id]);
  assert.equal(selected(1)[water.id],undefined);
  assert.deepEqual(ids(selected(1)),['1']);
  assert.deepEqual(ids({[water.id]:'bottom'}),['0','2']);
  assert.deepEqual(ids({...selected(1),[water.id]:'bottom'}),[]);
  assert.deepEqual(ids({[tile.id]:'removed'}),[]);
});
