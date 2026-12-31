import test from 'node:test';
import assert from 'node:assert/strict';
import { PRODUCTION_FORMS } from '../src/lib/runtime/bindings.ts';
import { controls, selected, machineKind, mechanicUnit, mechKindGroups } from '../src/lib/mechanics/editor.ts';
import { mechanicPrimary } from '../src/lib/mechanics/presentation.ts';
import { acceptsQuality, catalogLabels, deviceCatalogs, prototypeGroup } from '../src/lib/catalog.ts';
import { prototypeMilestone } from '../src/lib/runtime/types.ts';
import { productionGroup } from '../src/lib/mechanics/located.ts';
import { indexProcesses } from '../src/lib/mechanics/processes.ts';
import { menuChoices, processFields } from '../src/lib/mechanics/process-picker.ts';
import { buildNetwork } from '../src/lib/mechanics/network.ts';

const rated = (id, quality = 'normal') => ({ id, quality });
const installed = (values = {}) => ({controls: {fluid: false, input: false, output: false, heat: null, fuel: null, ...values}});
const roles = fields => fields.pickers.map(p => p.role);

test('primary icons, picker slots and new row menus share the generated registry', () => {
  const menu = mechKindGroups.flatMap(group => group.items.map(c => c.kind));
  for (const form of PRODUCTION_FORMS) {
    const row = {type: form.kind};
    assert.equal(menu.filter(kind => kind === row.type).length, 1);
    assert.equal(form.required_selection, row.type === 'process' ? 'process' : null);
    if (form.required_selection) assert.equal(form.selectors[0].role, form.required_selection);
    const entry = mechKindGroups.flatMap(g => g.items).find(i => i.kind === row.type);
    assert.equal(entry, form, 'both menus must use the complete Rust form');
    assert.ok(entry.selectors[0]);
    assert.equal(controls(row, null, false).pickers.length, 0);
    if (row.type === 'process') {
      row.process = {provider:'peer', id:'flow', revision:1};
      assert.deepEqual(roles(controls(row, null, false)), ['process']);
      assert.equal(mechanicUnit(row), '系数');
      assert.equal(mechanicUnit({...row,machine:rated('fixed')}), '台');
      row.item = rated('belt', 'rare');
      row.peer = {kind:'space'};
      assert.deepEqual(roles(controls(row, null, false)), ['process','item']);
      assert.equal(mechanicPrimary(row).role, 'item');
      assert.equal(mechanicUnit(row), '系数');
      assert.equal(mechanicUnit({...row,machine:rated('loader')}), '台');
      continue;
    }
    for (const selector of form.selectors) {
      row[selector.role] = selector.graded ? rated(selector.role) : '';
      if (selector.role === 'machine') assert.equal(machineKind(row.type), selector.catalog);
      assert.notEqual(selected(row, selector.role), undefined);
    }
    assert.deepEqual(roles(controls(row, null, false)), form.selectors.map(p => p.role));
    assert.equal(mechanicPrimary(row).role, form.selectors[0].role);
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
  assert.equal(mechanicUnit(m),'台');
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
  for (const {required_selection, selectors} of PRODUCTION_FORMS) {
    for (const {catalog, label, role, picker, selects_work} of selectors) {
      const restricted = !(required_selection === 'process' && role === 'item') && ['machine','fluid','item','resource','tile','process'].includes(role);
      assert.deepEqual(picker, restricted ? {prototype:role} : null);
      assert.equal(selects_work, ['recipe','resource'].includes(role));
      assert.equal(acceptsQuality(catalog), !['fluid', 'resource', 'tile'].includes(role));
      if (role !== 'machine') continue;
      assert(deviceCatalogs.has(catalog));
      assert.equal(prototypeGroup(catalog), 'entity');
      const marker = prototypeMilestone(catalog, 'mineral/1');
      assert.deepEqual(marker, {Prototype: {group:'entity', name:'mineral/1'}});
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

test('anonymous and colliding author parameters stay distinct from native selectors', () => {
  const menu = {
    sources: [{provider:'demo',revision:3}, {provider:'demo',revision:4}],
    axes: [
      {source:null,key:'quality',label:'品质',distinguishes:true},
      {source:0,key:'quality',label:'品质',distinguishes:true},
      {source:0,key:'__proto__',label:'筛网',distinguishes:true},
      {source:1,key:'fixed',label:'出厂设置',distinguishes:false},
    ],
  };
  assert.deepEqual(processFields(menu, null).map(f => f.label), ['品质']);
  assert.deepEqual(processFields(menu, 0).map(f => f.label), ['品质','品质（quality）','筛网']);
  assert.deepEqual(processFields(menu, 1).map(f => f.label), ['品质']);
  assert.deepEqual(processFields(menu, 1, true).map(f => f.label), ['出厂设置']);
  const options = menuChoices([{value:'quick',text:'同名'},{value:'slow',text:'同名'}], id => id);
  assert.equal(options.find(c => c.text === '同名（quick）').choice.value, 'quick');
  const modes = ['B','C'].map(id => ({
    title:'分拣',machine:rated('sorter','rare'),tile:null,process:{provider:'demo',revision:3,id},
    facets:[{key:'quality',label:'品质',value:'slow',text:'同名'},{key:'__proto__',label:'筛网',value:'fine',text:'fine'}],
  }));
  const index = indexProcesses(modes, (_, id) => id);
  assert.deepEqual(modes.map(m => mechanicPrimary({type:'process',...m},index).mode),
    ['分拣 · 品质 同名 · 筛网 fine · B', '分拣 · 品质 同名 · 筛网 fine · C']);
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

test('no terrain and the literal "null" can both be selected, independent of the empty filter', () => {
  const choices = menuChoices([{value:null,text:'无地格'}, {value:'null',text:null}], id => id);
  assert.equal(new Set(['', ...choices.map(c => c.id)]).size, 3);
  assert.equal(choices.find(c => c.text === '无地格').choice.value, null);
  assert.equal(choices.find(c => c.text === 'null').choice.value, 'null');
});
