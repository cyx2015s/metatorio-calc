import test from 'node:test';
import assert from 'node:assert/strict';
import { MechanicCommands } from '../src/lib/runtime/mechanic-commands.ts';

import { PRODUCTION_FORMS } from '../src/lib/runtime/bindings.ts';

function selector(role) {
  return PRODUCTION_FORMS.flatMap(form => form.selectors).find(field => field.role === role);
}

const recipePreset = () => ({
  kind:'recipe', fields:[{select:{role:'recipe',value:{id:'iron-plate',quality:'normal'}}}],
});

function fixture() {
  const first = {mechanics: [
    {id: 1, mechanic: {type: 'recipe'}},
    {id: 2, mechanic: {type: 'mining'}},
    {id: 3, mechanic: {type: 'tile-dispose'}},
  ]};
  const second = {mechanics: [{id: 1, mechanic: {type: 'boiler'}}]};
  const factories = new Map([['10:20', first], ['11:20', second]]);
  const messages = [];
  const host = {
    getFactory: ({project, factory}) => factories.get(`${project}:${factory}`) ?? null,
    async send(message) {
      messages.push(message);
      const action = message.action.action;
      const added = action['add-mechanic'];
      return {created:{mechanics:added ? [42] : []}};
    },
  };
  const scope = {project: 10, factory: 20};
  return {first, factories, messages, host, scope, commands: new MechanicCommands(host, scope)};
}

test('the captured scope does not follow later selection or caller mutation', async () => {
  const {commands, scope, messages} = fixture();
  scope.project = 11;
  await commands.prototypeEdit(1, selector('machine'), 'assembler', 'rare').apply();
  assert.equal(messages[0].scope, 'edit');
  assert.equal(messages[0].action.project, 10);
  assert.deepEqual(messages[0].action.target, {factory: 20});
  assert.deepEqual(messages[0].action.action.mechanic.action,
    {select:{role:'machine',value:{id: 'assembler', quality: 'rare'}}});
  assert.ok(Object.isFrozen(commands.scope));
});

test('a trial creates no write and commits its exact original message once requested', async () => {
  const {commands, scope, messages} = fixture();
  const proposed = commands.prototypeEdit(1, selector('recipe'), 'iron-plate', 'rare');
  scope.factory = 33;
  assert.equal(messages.length, 0);
  await proposed.apply();
  assert.equal(messages[0], proposed.message);
  assert.deepEqual(messages[0].action.target, {factory: 20});
  const canceled = commands.prototypeEdit(2, selector('resource'), 'uranium-ore');
  assert.deepEqual(canceled.message.action.action.mechanic.action, {select:{role:'resource',value:'uranium-ore'}});
  assert.equal(messages.length, 1);
});

test('a trial belongs to one published row including its universe location', () => {
  const {first, host, messages} = fixture();
  const commands = new MechanicCommands(host, {project: 10, factory: 20, kind: 'universe'});
  const row = first.mechanics[0] = {...first.mechanics[0], location: {kind:'planet', name:'nauvis'}};
  const unchanged = commands.prototypeEdit(1, selector('machine'), 'assembler').watchSource();
  first.mechanics.reverse();
  assert.equal(unchanged(), true);
  first.mechanics[2] = {...row, location:{kind:'space'}};
  assert.equal(unchanged(), false);
  first.mechanics.pop();
  assert.equal(unchanged(), false);
  const missing = commands.prototypeEdit(1, selector('machine'), 'assembler').watchSource();
  assert.equal(missing(), false);
  assert.deepEqual(messages, []);
});

test('machine edits send one field command without consulting the current layout with the original row ID', async () => {
  const {commands, messages} = fixture();
  for (const id of [1, 2, 3]) await commands.prototypeEdit(id, selector('machine'), 'machine', 'legendary').apply();
  assert.deepEqual(messages.map(message => message.action.action.mechanic),
    [1, 2, 3].map(mechanic => ({mechanic, action: {select:{role:'machine',value:{id: 'machine', quality: 'legendary'}}}})));
});

test('one guarded list write per gesture, including a merged group permutation', async () => {
  const {commands, scope, messages} = fixture();
  scope.project = 11;
  await commands.reorderMechanics([1, 2, 3]);
  assert.equal(messages.length, 0);
  await commands.reorderMechanics([2, 3, 1]);
  const order = [3, 2, 1];
  await commands.reorderMechanics(order);
  order.reverse();
  assert.deepEqual(messages.map(m => m.action.action), [
    {'mechanic-list': {reorder: {mechanic: 1, position: 2}}},
    {'mechanic-list': {'set-order': {mechanics: [3, 2, 1]}}},
  ]);
  assert.ok(messages.every(message => message.scope === 'edit' && message.action.project === 10 && message.action.target.factory === 20));
});

test('accepting a suggestion uses its typed selection and original location in the insertion', async () => {
  const {commands, scope, host, messages} = fixture();
  const universe = new MechanicCommands(host, {...scope, kind: 'universe'});
  host.universeAddLocation = () => { throw new Error('location must already be bound'); };
  const initial = {select:{role:'resource',value:'iron-ore'}};
  const location = {kind: 'planet', name: 'fulgora'};
  assert.equal(await commands.addMechanic({kind: 'mining', fields:[initial]}), 42);
  assert.equal(await universe.addMechanic({kind: 'mining', fields:[initial]}, location), 42);
  assert.deepEqual(messages, [
    {scope: 'edit', action: {project: 10, target: {factory: 20}, action: {
      'add-mechanic': {mechanic: {kind: 'mining', fields:[initial]}},
    }}},
    {scope: 'edit', action: {project: 10, target: {universe: 20}, action: {
      'add-mechanic': {location, mechanic: {kind: 'mining', fields:[initial]}},
    }}},
  ]);
});

test('deleted factory cannot redirect an old editor callback to another factory', async () => {
  const {commands, factories, messages} = fixture();
  factories.delete('10:20');
  await assert.rejects(commands.cloneMechanic(1), /目标工厂已不存在/);
  await assert.rejects(commands.addMechanic(recipePreset()), /目标工厂已不存在/);
  assert.equal(messages.length, 0);
});

test('failed dispatch aborts reorder instead of continuing with partial assumptions', async () => {
  const {commands, host, messages} = fixture();
  host.send = async message => { messages.push(message); throw new Error('dispatch rejected'); };
  await assert.rejects(commands.reorderMechanics([3, 2, 1]), /dispatch rejected/);
  assert.equal(messages.length, 1);
});

test('module edits preserve their payload and surface failed capability checks', async () => {
  const {commands, first, host, messages} = fixture();
  first.mechanics[0].mechanic.type = 'mining';
  await commands.setModuleSlot(1, 0, 'speed-module-3', 'legendary');
  assert.deepEqual(messages[0].action.action.mechanic.action,
    {module: {'set-module-slot': {slot: 0, module: {id: 'speed-module-3', quality: 'legendary'}}}});
  host.send = async message => { messages.push(message); throw new Error('不支持模块配置'); };
  await assert.rejects(commands.moduleMessage(3, 'clear-modules'), /不支持模块配置/);
  assert.equal(messages.length, 2);
  assert.deepEqual(messages[1].action.action.mechanic, {mechanic: 3, action: {module: 'clear-modules'}});
});

test('fusion edits preserve the device, fuel, temperature and inherited neighbours', async () => {
  const {commands, first, messages} = fixture();
  first.mechanics.push({id: 4, mechanic: {type: 'fusion-reactor'}}, {id: 5, mechanic: {type: 'fusion-generator'}});
  const fuel = {kind: 'item', item: {id: 'fusion-power-cell', quality: 'normal'}};
  await commands.prototypeEdit(4, selector('machine'), 'fusion-reactor', 'rare').apply();
  await commands.setNeighbours(4, null);
  await commands.setFuel(4, fuel);
  await commands.prototypeEdit(5, selector('machine'), 'fusion-generator', 'legendary').apply();
  await commands.setTemperature(5, {input: 4000000});
  assert.deepEqual(messages.map(m => m.action.action.mechanic), [
    {mechanic: 4, action: {select:{role:'machine',value:{id: 'fusion-reactor', quality: 'rare'}}}},
    {mechanic: 4, action: {'set-neighbours': null}},
    {mechanic: 4, action: {'set-fuel': fuel}},
    {mechanic: 5, action: {select:{role:'machine',value:{id: 'fusion-generator', quality: 'legendary'}}}},
    {mechanic: 5, action: {'set-temperature': {input: 4000000}}},
  ]);
});

test('temperatures do not need a type lookup and resolve one captured scope per write', async () => {
  const {scope, host, messages} = fixture();
  let resolutions = 0;
  host.getFactory = () => {
    resolutions++;
    return {get mechanics() { throw new Error('temperature must not scan the document'); }};
  };
  const commands = new MechanicCommands(host, {...scope, kind: 'universe'});
  scope.factory = 42;
  const edits = [{input: 4000000}, {output: 250}, {fuel: null}, {heat: 5000.01}];
  for (const edit of edits) await commands.setTemperature(1, edit);
  assert.equal(resolutions, edits.length);
  assert.deepEqual(messages, edits.map(edit => ({
    scope: 'edit',
    action: {project: 10, target: {universe: 20}, action: {mechanic: {mechanic: 1, action: {'set-temperature': edit}}}},
  })));
  await assert.rejects(commands.setTemperature(1, {input: NaN}), /有限数值/);
  await assert.rejects(commands.setTemperature(1, {heat: Infinity}), /有限数值/);
  assert.equal(messages.length, edits.length, 'non-finite drafts must not serialize as null');
});

test('field commands do not scan the document or wrap null, zero and launch presets in objects', async () => {
  const {commands, host, messages} = fixture();
  host.getFactory = () => ({get mechanics() { throw new Error('unexpected type lookup'); }});
  await commands.prototypeEdit(1, selector('recipe'), 'iron-plate', 'rare').apply();
  await commands.prototypeEdit(1, selector('machine'), 'electric-furnace').apply();
  await commands.setFuel(1, null);
  await commands.prototypeEdit(2, selector('resource'), 'iron-ore').apply();
  await commands.prototypeEdit(3, selector('tile'), 'lava').apply();
  await commands.prototypeEdit(4, selector('item'), 'yumako-seed').apply();
  await commands.prototypeEdit(5, selector('fluid'), 'steam').apply();
  await commands.prototypeEdit(6, selector('accumulator'), 'accumulator', 'rare').apply();
  await commands.setNeighbours(7, 0);
  await commands.setLaunch(8, 'slots');
  await commands.setLaunch(8, {silo: 'small'});
  await commands.setLaunch(8, 'weight');
  await commands.clearModules(1);
  await assert.rejects(commands.setNeighbours(7, NaN), /有限数值/);
  assert.deepEqual(messages.map(m => m.action.action.mechanic.action), [
    {select:{role:'recipe',value:{id: 'iron-plate', quality: 'rare'}}},
    {select:{role:'machine',value:{id: 'electric-furnace', quality: 'normal'}}},
    {'set-fuel': null},
    {select:{role:'resource',value:'iron-ore'}},
    {select:{role:'tile',value:'lava'}},
    {select:{role:'item',value:{id: 'yumako-seed', quality: 'normal'}}},
    {select:{role:'fluid',value:'steam'}},
    {select:{role:'accumulator',value:{id: 'accumulator', quality: 'rare'}}},
    {'set-neighbours': 0},
    {'set-launch': 'slots'},
    {'set-launch': {silo: 'small'}},
    {'set-launch': 'weight'},
    {module: 'clear-modules'},
  ]);
});

test('universe lists retain their operations while local and orbital cargo share the item edit', async () => {
  const {scope, host, messages} = fixture();
  host.getFactory = () => ({
    mechanics: [
      {id: 1, location: {kind: 'space'}, mechanic: {type:'item-launch'}},
      {id: 9, location: {kind: 'planet', name:'nauvis'}, mechanic: {type: 'orbital-drop'}},
      {id: 10, get mechanic() { throw new Error('unrelated mechanism projected'); }},
    ],
    get targets() { throw new Error('unrelated targets projected'); },
  });
  host.universeAddLocation = () => ({kind: 'space'});
  const commands = new MechanicCommands(host, {...scope, kind: 'universe'});
  const field = {select:{role:'machine',value:{id:'steam-engine',quality:'rare'}}};
  assert.equal(await commands.addMechanic({kind: 'generator', fields:[field]}), 42);
  await commands.cloneMechanic(1);
  await commands.reorderMechanic(1, 1);
  await commands.setMechanicEnabled(1, false);
  await commands.prototypeEdit(9, selector('item'), 'iron-plate').apply();
  await commands.prototypeEdit(1, selector('item'), 'steel-plate').apply();
  await commands.removeMechanic(1);
  assert.deepEqual(messages.map(m => m.action.action), [
    {'add-mechanic': {location: {kind:'space'}, mechanic: {kind:'generator', fields:[field]}}},
    {'mechanic-list': {clone: {mechanic:1}}},
    {'mechanic-list': {reorder: {mechanic:1, position:1}}},
    {'mechanic-list': {'set-enabled': {mechanic:1, enabled:false}}},
    {mechanic: {mechanic:9, action:{select:{role:'item',value:{id:'iron-plate', quality:'normal'}}}}},
    {mechanic: {mechanic:1, action:{select:{role:'item',value:{id:'steel-plate', quality:'normal'}}}}},
    {'mechanic-list': {remove: {mechanic:1}}},
  ]);
  assert.ok(messages.every(m => m.scope === 'edit' && m.action.target.universe === 20));
});

test('new mechanism selection uses the receipt even when the list grows again', async () => {
  const {commands, host, first} = fixture();
  host.send = async () => {
    first.mechanics.push({id: 21, mechanic: {type:'recipe'}}, {id: 22, mechanic: {type:'recipe'}});
    return {created:{mechanics:[21]}};
  };
  assert.equal(await commands.addMechanic(recipePreset()), 21);
  host.send = async () => ({created:{mechanics:[]}});
  assert.equal(await commands.addMechanic(recipePreset()), undefined);
});

test('a process selection is one keyed edit, with no separately supplied device or rates', async () => {
  const selected = { provider:'wet', id:'recycle', revision:1 };
  const initial = { select:{role:'process',value:selected} };
  const location = { kind:'planet', name:'nauvis' };
  for (const kind of ['factory', 'universe']) {
    const { host, scope, messages } = fixture();
    const commands = new MechanicCommands(host, {...scope, kind});
    const id = await commands.addMechanic({kind: 'process', fields:[initial]}, location);
    const mechanic = {kind:'process', fields:[initial]};
    assert.deepEqual(messages[0], {scope:'edit', action:{
      project:10, target:{[kind]:20},
      action:{'add-mechanic':kind === 'universe' ? { location, mechanic } : {mechanic}},
    }});
    const second = { ...selected, id:'{"serial":18446744073709551615,"literal":"}"}' };
    await commands.setProcess(id, second);
    assert.deepEqual(messages[1].action.action.mechanic, {mechanic:id, action:{select:{role:'process',value:second}}});
    assert.equal(messages.length, 2);
  }
});

test('replacement uses the insertion template but never reads a new cargo destination', async () => {
  const {commands, scope, host, messages} = fixture();
  const universe = new MechanicCommands(host, {...scope, kind: 'universe'});
  host.universeAddLocation = () => { throw new Error('the row owns its location'); };
  const cargo = {kind:'orbital-drop',fields:[{select:{role:'item',value:{id:'gear',quality:'rare'}}}]};
  const process = {kind:'process',fields:[{select:{role:'process',value:{provider:'third',revision:3,id:'left'}}}]};
  await commands.replaceMechanic(1,process);
  await universe.replaceMechanic(2,cargo);
  await universe.replaceMechanic(2,process);
  assert.deepEqual(messages.map(m=>m.action),[
    {project:10, target:{factory:20}, action:{'replace-mechanic':{mechanic:1,with:process}}},
    {project:10, target:{universe:20}, action:{'replace-mechanic':{mechanic:2,with:cargo}}},
    {project:10, target:{universe:20}, action:{'replace-mechanic':{mechanic:2,with:process}}},
  ]);
});
